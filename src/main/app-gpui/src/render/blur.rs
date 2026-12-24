use std::cell::RefCell;
use std::collections::VecDeque;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use parking_lot::{Condvar, Mutex};
use smallvec::SmallVec;
use tiny_skia::Pixmap;

pub fn sigma_for_shadow_blur(blur: f32) -> f32 {
    blur / 2.0
}

pub fn box_radius(sigma: f32) -> usize {
    if sigma <= 0.0 {
        return 0;
    }
    let kernel = box_kernel(sigma);
    kernel.radius + usize::from(kernel.edge > 0)
}

#[derive(Clone, Copy)]
struct BoxKernel {
    radius: usize,
    edge: u32,
    denominator: u32,
}

fn box_kernel(sigma: f32) -> BoxKernel {
    let variance = sigma * sigma;
    let radius = (((1.0 + 4.0 * variance).sqrt() - 1.0) * 0.5).floor() as usize;
    let r = radius as f32;
    let edge = ((2.0 * r + 1.0) * (variance - r * (r + 1.0))
        / (2.0 * (3.0 * (r + 1.0).powi(2) - variance)))
        .clamp(0.0, 1.0);
    let edge = (edge * 1024.0).round() as u32;
    let denominator = (radius as u32 * 2 + 1) * 1024 + 2 * edge;
    BoxKernel {
        radius,
        edge,
        denominator,
    }
}

const PARALLEL_BLUR_MIN_PIXELS: usize = 65_536;
const MAX_POOL_WORKERS: usize = 7;

static SCRATCH_RECLAIM_GENERATION: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
struct BlurScratch {
    generation: u64,
    data: Vec<u8>,
    scratch: Vec<u8>,
    transposed: Vec<u8>,
    sums_rgba: Vec<[u32; 4]>,
    sums_alpha: Vec<u32>,
}

impl BlurScratch {
    fn sync_generation(&mut self) {
        let current = SCRATCH_RECLAIM_GENERATION.load(Ordering::Acquire);
        if self.generation != current {
            self.generation = current;
            self.data = Vec::new();
            self.scratch = Vec::new();
            self.transposed = Vec::new();
            self.sums_rgba = Vec::new();
            self.sums_alpha = Vec::new();
        }
    }
}

#[derive(Default)]
struct LineScratch {
    generation: u64,
    first: Vec<u8>,
    second: Vec<u8>,
}

impl LineScratch {
    fn sync_generation(&mut self) {
        let current = SCRATCH_RECLAIM_GENERATION.load(Ordering::Acquire);
        if self.generation != current {
            self.generation = current;
            self.first = Vec::new();
            self.second = Vec::new();
        }
    }
}

thread_local! {
    static BLUR_SCRATCH: RefCell<BlurScratch> = RefCell::new(BlurScratch::default());
    static LINE_SCRATCH: RefCell<LineScratch> = RefCell::new(LineScratch::default());
}

pub(crate) fn scratch_generation() -> u64 {
    SCRATCH_RECLAIM_GENERATION.load(Ordering::Acquire)
}

pub(crate) fn reclaim_scratch() {
    SCRATCH_RECLAIM_GENERATION.fetch_add(1, Ordering::AcqRel);
    BLUR_SCRATCH.with(|scratch| scratch.borrow_mut().sync_generation());
    LINE_SCRATCH.with(|scratch| scratch.borrow_mut().sync_generation());
    if let Some(pool) = BlurPool::get_initialized() {
        let workers = pool.workers + 1;
        pool.run(workers, |_| {
            BLUR_SCRATCH.with(|scratch| scratch.borrow_mut().sync_generation());
            LINE_SCRATCH.with(|scratch| scratch.borrow_mut().sync_generation());
        });
    }
}

pub(crate) fn pool_worker_count() -> usize {
    BlurPool::global().workers + 1
}

pub(crate) fn run_parallel<F>(total: usize, work: F)
where
    F: Fn(usize) + Sync,
{
    BlurPool::global().run(total, work);
}

struct TaskBatch {
    work: *const (dyn Fn(usize) + Sync),
    next: AtomicUsize,
    total: usize,
    completed: Mutex<usize>,
    done: Condvar,
    panicked: AtomicBool,
}

unsafe impl Send for TaskBatch {}
unsafe impl Sync for TaskBatch {}

impl TaskBatch {
    fn claim(&self) -> Option<usize> {
        self.next
            .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                (current < self.total).then_some(current + 1)
            })
            .ok()
    }

    fn is_claimed_out(&self) -> bool {
        self.next.load(Ordering::Acquire) >= self.total
    }

    fn cancel_unclaimed(&self) -> usize {
        let previous = self.next.swap(self.total, Ordering::AcqRel);
        self.total.saturating_sub(previous)
    }

    fn complete(&self, count: usize) {
        let mut completed = self.completed.lock();
        *completed += count;
        if *completed >= self.total {
            self.done.notify_all();
        }
    }

    fn run_index(&self, index: usize) {
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            let work = unsafe { &*self.work };
            work(index);
        }));
        if outcome.is_err() {
            self.panicked.store(true, Ordering::Release);
        }
        self.complete(1);
    }

    fn wait_done(&self) {
        let mut completed = self.completed.lock();
        while *completed < self.total {
            self.done.wait(&mut completed);
        }
    }
}

struct BatchGuard<'a>(&'a TaskBatch);

impl Drop for BatchGuard<'_> {
    fn drop(&mut self) {
        let skipped = self.0.cancel_unclaimed();
        if skipped > 0 {
            self.0.complete(skipped);
        }
        self.0.wait_done();
    }
}

struct PoolShared {
    queue: Mutex<VecDeque<Arc<TaskBatch>>>,
    wake: Condvar,
}

struct BlurPool {
    shared: Arc<PoolShared>,
    workers: usize,
}

static BLUR_POOL: std::sync::OnceLock<BlurPool> = std::sync::OnceLock::new();

impl BlurPool {
    fn get_initialized() -> Option<&'static Self> {
        BLUR_POOL.get()
    }

    fn global() -> &'static Self {
        BLUR_POOL.get_or_init(BlurPool::new)
    }

    fn new() -> Self {
        let workers = std::thread::available_parallelism()
            .map(std::num::NonZeroUsize::get)
            .unwrap_or(1)
            .saturating_sub(1)
            .min(MAX_POOL_WORKERS);
        let shared = Arc::new(PoolShared {
            queue: Mutex::new(VecDeque::new()),
            wake: Condvar::new(),
        });
        let mut spawned = 0;
        for index in 0..workers {
            let shared = shared.clone();
            let result = std::thread::Builder::new()
                .name(format!("blur-worker-{index}"))
                .spawn(move || loop {
                    let batch_and_index = {
                        let mut queue = shared.queue.lock();
                        loop {
                            while queue.is_empty() {
                                shared.wake.wait(&mut queue);
                            }
                            let Some(batch) = queue.front().cloned() else {
                                continue;
                            };
                            let Some(task_index) = batch.claim() else {
                                queue.pop_front();
                                continue;
                            };
                            if batch.is_claimed_out() {
                                queue.pop_front();
                            }
                            break (batch, task_index);
                        }
                    };
                    batch_and_index.0.run_index(batch_and_index.1);
                });
            if result.is_ok() {
                spawned += 1;
            }
        }
        Self {
            shared,
            workers: spawned,
        }
    }

    fn run<F>(&self, total: usize, work: F)
    where
        F: Fn(usize) + Sync,
    {
        if total == 0 {
            return;
        }
        if total == 1 || self.workers == 0 {
            for index in 0..total {
                work(index);
            }
            return;
        }
        let work_ref: &(dyn Fn(usize) + Sync) = &work;
        let work_ptr: *const (dyn Fn(usize) + Sync) = unsafe { std::mem::transmute(work_ref) };
        let batch = Arc::new(TaskBatch {
            work: work_ptr,
            next: AtomicUsize::new(0),
            total,
            completed: Mutex::new(0),
            done: Condvar::new(),
            panicked: AtomicBool::new(false),
        });
        let guard = BatchGuard(&batch);
        {
            let mut queue = self.shared.queue.lock();
            queue.push_back(batch.clone());
            self.shared.wake.notify_all();
        }
        while let Some(index) = batch.claim() {
            batch.run_index(index);
        }
        drop(guard);
        if batch.panicked.load(Ordering::Acquire) {
            panic!("blur worker panicked");
        }
    }
}

pub(crate) fn parallel_chunks<F>(target: &mut [u8], chunk_size: usize, work: F)
where
    F: Fn(usize, &mut [u8]) + Sync,
{
    if chunk_size == 0 || target.is_empty() {
        return;
    }
    let chunks: SmallVec<[Mutex<&mut [u8]>; 16]> =
        target.chunks_mut(chunk_size).map(Mutex::new).collect();
    BlurPool::global().run(chunks.len(), |chunk_idx| {
        let mut dst_chunk = chunks[chunk_idx].lock();
        work(chunk_idx, &mut dst_chunk);
    });
}

fn worker_count(work_items: usize, min_items_per_worker: usize) -> usize {
    let available = std::thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(1)
        .min(MAX_POOL_WORKERS + 1);
    (work_items / min_items_per_worker.max(1)).clamp(1, available)
}

fn transpose_columns_to_rows_parallel(
    columns: &[u8],
    target: &mut [u8],
    width: usize,
    height: usize,
    rows_per: usize,
) {
    let row_bytes = width * 4;
    parallel_chunks(target, rows_per * row_bytes, |chunk_idx, dst_chunk| {
        let y_start = chunk_idx * rows_per;
        let chunk_rows = dst_chunk.len() / row_bytes;
        for dy in 0..chunk_rows {
            let y = y_start + dy;
            let dst_row = dy * row_bytes;
            for x in 0..width {
                let from = (x * height + y) * 4;
                let to = dst_row + x * 4;
                dst_chunk[to..to + 4].copy_from_slice(&columns[from..from + 4]);
            }
        }
    });
}

pub fn blur(pixmap: &mut Pixmap, sigma: f32) {
    if sigma <= 0.0 {
        return;
    }
    let width = pixmap.width() as usize;
    let height = pixmap.height() as usize;
    if width == 0 || height == 0 {
        return;
    }

    let byte_len = width * height * 4;
    let kernel = box_kernel(sigma);
    BLUR_SCRATCH.with_borrow_mut(|bufs| {
        bufs.sync_generation();
        bufs.data.clear();
        bufs.data.extend_from_slice(pixmap.data());
        bufs.scratch.resize(byte_len, 0);

        if width * height >= PARALLEL_BLUR_MIN_PIXELS {
            let h_workers = worker_count(height, 32);
            let v_workers = worker_count(width, 32);
            let row_bytes = width * 4;
            let rows_per = height.div_ceil(h_workers);
            let cols_per = width.div_ceil(v_workers);
            let col_bytes = height * 4;
            bufs.transposed.resize(byte_len, 0);
            let data = &mut bufs.data[..byte_len];
            let scratch = &mut bufs.scratch[..byte_len];
            let transposed = &mut bufs.transposed[..byte_len];

            for _ in 0..3 {
                let data_ref: &[u8] = data;
                parallel_chunks(scratch, rows_per * row_bytes, |chunk_idx, dst_chunk| {
                    let start = chunk_idx * rows_per * row_bytes;
                    let src_chunk = &data_ref[start..start + dst_chunk.len()];
                    let chunk_rows = src_chunk.len() / row_bytes;
                    box_blur_horizontal(src_chunk, dst_chunk, width, chunk_rows, kernel);
                });

                let scratch_ref: &[u8] = scratch;
                parallel_chunks(transposed, cols_per * col_bytes, |chunk_idx, dst_chunk| {
                    let x_start = chunk_idx * cols_per;
                    let chunk_cols = dst_chunk.len() / col_bytes;
                    LINE_SCRATCH.with_borrow_mut(|line| {
                        line.sync_generation();
                        line.first.resize(col_bytes, 0);
                        line.second.resize(col_bytes, 0);
                        let col_in = &mut line.first[..col_bytes];
                        let col_out = &mut line.second[..col_bytes];
                        for dx in 0..chunk_cols {
                            let x = x_start + dx;
                            for y in 0..height {
                                let from = (y * width + x) * 4;
                                let to = y * 4;
                                col_in[to..to + 4].copy_from_slice(&scratch_ref[from..from + 4]);
                            }
                            box_blur_horizontal(col_in, col_out, height, 1, kernel);
                            let dst_off = dx * col_bytes;
                            dst_chunk[dst_off..dst_off + col_bytes].copy_from_slice(col_out);
                        }
                    });
                });

                transpose_columns_to_rows_parallel(transposed, data, width, height, rows_per);
            }
            pixmap.data_mut().copy_from_slice(data);
            return;
        }

        bufs.sums_rgba.resize(width, [0u32; 4]);
        let data = &mut bufs.data[..byte_len];
        let scratch = &mut bufs.scratch[..byte_len];
        let sums = &mut bufs.sums_rgba[..width];
        for _ in 0..3 {
            box_blur_horizontal(data, scratch, width, height, kernel);
            box_blur_vertical(scratch, data, width, height, kernel, sums);
        }
        pixmap.data_mut().copy_from_slice(data);
    });
}

pub fn blur_transparent(pixmap: &mut Pixmap, sigma: f32) {
    if sigma <= 0.0 {
        return;
    }
    let width = pixmap.width() as usize;
    let height = pixmap.height() as usize;
    if width == 0 || height == 0 {
        return;
    }
    let kernel = box_kernel(sigma);
    let guard = box_radius(sigma) * 2;
    let row_width = width + guard * 2;
    let row_bytes = width * 4;
    let column_width = height + guard * 2;
    let byte_len = width * height * 4;

    BLUR_SCRATCH.with_borrow_mut(|bufs| {
        bufs.sync_generation();
        if width * height >= PARALLEL_BLUR_MIN_PIXELS {
            bufs.scratch.resize(byte_len, 0);
            bufs.transposed.resize(byte_len, 0);
            let horizontal = &mut bufs.scratch[..byte_len];
            let blurred_cols = &mut bufs.transposed[..byte_len];
            let h_workers = worker_count(height, 32);
            let rows_per = height.div_ceil(h_workers);
            let src_data = pixmap.data();
            let padded_row_bytes = row_width * 4;

            parallel_chunks(horizontal, rows_per * row_bytes, |chunk_idx, dst_chunk| {
                let start = chunk_idx * rows_per * row_bytes;
                let src_chunk = &src_data[start..start + dst_chunk.len()];
                let chunk_rows = src_chunk.len() / row_bytes;
                LINE_SCRATCH.with_borrow_mut(|line| {
                    line.sync_generation();
                    line.first.resize(padded_row_bytes, 0);
                    line.second.resize(padded_row_bytes, 0);
                    for y in 0..chunk_rows {
                        line.first[..padded_row_bytes].fill(0);
                        let offset = y * row_bytes;
                        line.first[guard * 4..guard * 4 + row_bytes]
                            .copy_from_slice(&src_chunk[offset..offset + row_bytes]);
                        for _ in 0..3 {
                            box_blur_horizontal(
                                &line.first[..padded_row_bytes],
                                &mut line.second[..padded_row_bytes],
                                row_width,
                                1,
                                kernel,
                            );
                            std::mem::swap(&mut line.first, &mut line.second);
                        }
                        dst_chunk[offset..offset + row_bytes]
                            .copy_from_slice(&line.first[guard * 4..guard * 4 + row_bytes]);
                    }
                });
            });

            let v_workers = worker_count(width, 32);
            let cols_per = width.div_ceil(v_workers);
            let col_bytes = height * 4;
            let padded_col_bytes = column_width * 4;
            let horizontal_ref: &[u8] = horizontal;

            parallel_chunks(
                blurred_cols,
                cols_per * col_bytes,
                |chunk_idx, dst_chunk| {
                    let x_start = chunk_idx * cols_per;
                    let chunk_cols = dst_chunk.len() / col_bytes;
                    LINE_SCRATCH.with_borrow_mut(|line| {
                        line.sync_generation();
                        line.first.resize(padded_col_bytes, 0);
                        line.second.resize(padded_col_bytes, 0);
                        for dx in 0..chunk_cols {
                            let x = x_start + dx;
                            line.first[..padded_col_bytes].fill(0);
                            for y in 0..height {
                                let from = (y * width + x) * 4;
                                let to = (y + guard) * 4;
                                line.first[to..to + 4]
                                    .copy_from_slice(&horizontal_ref[from..from + 4]);
                            }
                            for _ in 0..3 {
                                box_blur_horizontal(
                                    &line.first[..padded_col_bytes],
                                    &mut line.second[..padded_col_bytes],
                                    column_width,
                                    1,
                                    kernel,
                                );
                                std::mem::swap(&mut line.first, &mut line.second);
                            }
                            let dst_off = dx * col_bytes;
                            dst_chunk[dst_off..dst_off + col_bytes]
                                .copy_from_slice(&line.first[guard * 4..(guard + height) * 4]);
                        }
                    });
                },
            );

            transpose_columns_to_rows_parallel(
                blurred_cols,
                pixmap.data_mut(),
                width,
                height,
                rows_per,
            );
            return;
        }

        let padded_height = height + guard * 2;
        let padded_bytes = padded_height * row_bytes;
        let padded_row_bytes = row_width * 4;
        bufs.data.resize(padded_bytes, 0);
        bufs.data[..padded_bytes].fill(0);
        bufs.scratch.resize(padded_bytes, 0);
        bufs.sums_rgba.resize(width, [0u32; 4]);

        LINE_SCRATCH.with_borrow_mut(|line| {
            line.sync_generation();
            line.first.resize(padded_row_bytes, 0);
            line.second.resize(padded_row_bytes, 0);
            for y in 0..height {
                line.first[..padded_row_bytes].fill(0);
                let offset = y * row_bytes;
                line.first[guard * 4..guard * 4 + row_bytes]
                    .copy_from_slice(&pixmap.data()[offset..offset + row_bytes]);
                for _ in 0..3 {
                    box_blur_horizontal(
                        &line.first[..padded_row_bytes],
                        &mut line.second[..padded_row_bytes],
                        row_width,
                        1,
                        kernel,
                    );
                    std::mem::swap(&mut line.first, &mut line.second);
                }
                let target = (y + guard) * row_bytes;
                bufs.data[target..target + row_bytes]
                    .copy_from_slice(&line.first[guard * 4..guard * 4 + row_bytes]);
            }
        });

        let sums = &mut bufs.sums_rgba[..width];
        for _ in 0..3 {
            box_blur_vertical(
                &bufs.data[..padded_bytes],
                &mut bufs.scratch[..padded_bytes],
                width,
                padded_height,
                kernel,
                sums,
            );
            std::mem::swap(&mut bufs.data, &mut bufs.scratch);
        }
        pixmap
            .data_mut()
            .copy_from_slice(&bufs.data[guard * row_bytes..(guard + height) * row_bytes]);
    });
}

pub fn blur_alpha(pixmap: &mut Pixmap, sigma: f32) {
    if sigma <= 0.0 {
        return;
    }
    let width = pixmap.width() as usize;
    let height = pixmap.height() as usize;
    if width == 0 || height == 0 {
        return;
    }
    let pixels = width * height;
    let kernel = box_kernel(sigma);
    let radius = kernel.radius;

    BLUR_SCRATCH.with_borrow_mut(|bufs| {
        bufs.sync_generation();
        bufs.data.clear();
        bufs.data.extend(
            pixmap
                .data()
                .as_chunks::<4>()
                .0
                .iter()
                .map(|pixel| pixel[3]),
        );
        bufs.scratch.resize(pixels, 0);
        bufs.sums_alpha.resize(width, 0);

        let data = &mut bufs.data[..pixels];
        let scratch = &mut bufs.scratch[..pixels];
        let sums = &mut bufs.sums_alpha[..width];
        for _ in 0..3 {
            for y in 0..height {
                let row = y * width;
                let mut sum = u32::from(data[row]) * radius as u32;
                for x in 0..=radius.min(width - 1) {
                    sum += u32::from(data[row + x]);
                }
                sum += u32::from(data[row + width - 1]) * radius.saturating_sub(width - 1) as u32;
                for x in 0..width {
                    scratch[row + x] = filtered(
                        sum,
                        data[row + x.saturating_sub(radius + 1)],
                        data[row + (x + radius + 1).min(width - 1)],
                        kernel,
                    );
                    sum = sum.saturating_sub(u32::from(data[row + x.saturating_sub(radius)]))
                        + u32::from(data[row + (x + radius + 1).min(width - 1)]);
                }
            }
            for x in 0..width {
                sums[x] = u32::from(scratch[x]) * radius as u32;
            }
            for y in 0..=radius.min(height - 1) {
                for x in 0..width {
                    sums[x] += u32::from(scratch[y * width + x]);
                }
            }
            for x in 0..width {
                sums[x] += u32::from(scratch[(height - 1) * width + x])
                    * radius.saturating_sub(height - 1) as u32;
            }
            for y in 0..height {
                let row = y * width;
                let leaving = y.saturating_sub(radius) * width;
                let entering = (y + radius + 1).min(height - 1) * width;
                let outer_leaving = y.saturating_sub(radius + 1) * width;
                for x in 0..width {
                    data[row + x] = filtered(
                        sums[x],
                        scratch[outer_leaving + x],
                        scratch[entering + x],
                        kernel,
                    );
                    sums[x] = sums[x].saturating_sub(u32::from(scratch[leaving + x]))
                        + u32::from(scratch[entering + x]);
                }
            }
        }
        for (pixel, &alpha) in pixmap
            .data_mut()
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(data.iter())
        {
            pixel[3] = alpha;
        }
    });
}

fn box_blur_horizontal(
    source: &[u8],
    target: &mut [u8],
    width: usize,
    height: usize,
    kernel: BoxKernel,
) {
    let radius = kernel.radius;
    let source = source.as_chunks::<4>().0;
    let target = target.as_chunks_mut::<4>().0;
    for y in 0..height {
        let row = y * width;
        let mut sums = [0u32; 4];
        for x in 0..=radius.min(width - 1) {
            for channel in 0..4 {
                sums[channel] += u32::from(source[row + x][channel]);
            }
        }
        for channel in 0..4 {
            sums[channel] += u32::from(source[row][channel]) * radius as u32
                + u32::from(source[row + width - 1][channel])
                    * radius.saturating_sub(width - 1) as u32;
        }
        for x in 0..width {
            let first = &source[row + x.saturating_sub(radius + 1)];
            let last = &source[row + (x + radius + 1).min(width - 1)];
            let leaving = &source[row + x.saturating_sub(radius)];
            for channel in 0..4 {
                target[row + x][channel] =
                    filtered(sums[channel], first[channel], last[channel], kernel);
                sums[channel] = sums[channel].saturating_sub(u32::from(leaving[channel]))
                    + u32::from(last[channel]);
            }
        }
    }
}

fn box_blur_vertical(
    source: &[u8],
    target: &mut [u8],
    width: usize,
    height: usize,
    kernel: BoxKernel,
    sums: &mut [[u32; 4]],
) {
    let radius = kernel.radius;
    let source = source.as_chunks::<4>().0;
    let target = target.as_chunks_mut::<4>().0;
    let top_row = &source[..width];
    let bottom_row = &source[(height - 1) * width..height * width];
    let bottom_repeat = radius.saturating_sub(height - 1) as u32;
    for x in 0..width {
        for channel in 0..4 {
            sums[x][channel] = u32::from(top_row[x][channel]) * radius as u32
                + u32::from(bottom_row[x][channel]) * bottom_repeat;
        }
    }
    for y in 0..=radius.min(height - 1) {
        let row = &source[y * width..(y + 1) * width];
        for x in 0..width {
            for channel in 0..4 {
                sums[x][channel] += u32::from(row[x][channel]);
            }
        }
    }
    for y in 0..height {
        let first_row = &source[y.saturating_sub(radius + 1) * width..][..width];
        let last_row = &source[(y + radius + 1).min(height - 1) * width..][..width];
        let leaving_row = &source[y.saturating_sub(radius) * width..][..width];
        let out_row = &mut target[y * width..(y + 1) * width];
        for x in 0..width {
            for channel in 0..4 {
                out_row[x][channel] = filtered(
                    sums[x][channel],
                    first_row[x][channel],
                    last_row[x][channel],
                    kernel,
                );
                sums[x][channel] = sums[x][channel]
                    .saturating_sub(u32::from(leaving_row[x][channel]))
                    + u32::from(last_row[x][channel]);
            }
        }
    }
}

#[inline]
fn filtered(sum: u32, first: u8, last: u8, kernel: BoxKernel) -> u8 {
    let value = sum * 1024 + (u32::from(first) + u32::from(last)) * kernel.edge;
    ((value + kernel.denominator / 2) / kernel.denominator) as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    use tiny_skia::{Color, Paint, Rect, Transform};

    #[test]
    fn a_zero_sigma_is_a_no_op() {
        let mut pixmap = Pixmap::new(8, 8).expect("pixmap");
        pixmap.fill(Color::from_rgba8(255, 0, 0, 255));
        let before = pixmap.data().to_vec();
        blur(&mut pixmap, 0.0);
        assert_eq!(pixmap.data(), &before[..]);
    }

    #[test]
    fn a_uniform_image_stays_uniform_when_blur_exceeds_its_dimensions() {
        for (width, height) in [(1, 1), (2, 3), (3, 1), (1, 30), (30, 1)] {
            let mut image = Pixmap::new(width, height).unwrap();
            image.fill(Color::from_rgba8(160, 80, 40, 255));
            let before = image.data().to_vec();
            blur(&mut image, 20.0);
            assert_eq!(image.data(), &before, "{width}x{height}");
            blur_alpha(&mut image, 20.0);
            assert_eq!(image.data(), &before, "alpha {width}x{height}");
        }
    }

    #[test]
    fn small_images_repeat_both_edges_during_blur() {
        for (width, height) in [(2, 1), (1, 2)] {
            let source = [0, 0, 0, 255, 255, 255, 255, 255];
            let mut result = [0; 8];
            let kernel = BoxKernel {
                radius: 2,
                edge: 0,
                denominator: 5120,
            };
            if width == 2 {
                box_blur_horizontal(&source, &mut result, width, height, kernel);
            } else {
                let mut sums = vec![[0u32; 4]; width];
                box_blur_vertical(&source, &mut result, width, height, kernel, &mut sums);
            }
            assert_eq!(result, [102, 102, 102, 255, 153, 153, 153, 255]);
        }
    }

    #[test]
    fn blur_approximates_electron_at_small_sigmas() {
        for (sigma, expected) in [
            (0.5, [0, 0, 0, 27, 228, 255, 255, 255, 255]),
            (1.0, [0, 1, 15, 76, 178, 240, 254, 255, 255]),
            (1.5, [0, 11, 39, 94, 161, 216, 244, 253, 255]),
            (2.0, [3, 26, 57, 102, 153, 198, 229, 245, 254]),
            (3.0, [17, 51, 78, 110, 145, 177, 204, 224, 247]),
        ] {
            let mut image = Pixmap::new(256, 128).unwrap();
            image.fill(Color::BLACK);
            for y in 0..128 {
                for x in 128..256 {
                    let offset = (y * 256 + x) as usize * 4;
                    image.data_mut()[offset..offset + 4].copy_from_slice(&[255; 4]);
                }
            }
            blur(&mut image, sigma);
            for (offset, expected) in [-5, -3, -2, -1, 0, 1, 2, 3, 5].into_iter().zip(expected) {
                let actual = image.pixel((128 + offset) as u32, 64).unwrap().red();
                assert!(
                    actual.abs_diff(expected) <= 3,
                    "sigma={sigma}, offset={offset}: {actual} vs {expected}"
                );
            }
        }
    }

    #[test]
    fn transparent_blur_matches_a_padded_reference() {
        for (width, height, sigma) in [
            (1, 1, 0.5),
            (2, 3, 1.0),
            (19, 7, 4.0),
            (31, 17, 8.0),
            (200, 1, 10.0),
        ] {
            let mut original = Pixmap::new(width, height).unwrap();
            for (index, pixel) in original
                .data_mut()
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .enumerate()
            {
                let alpha = (index.wrapping_mul(77).wrapping_add(31) % 256) as u8;
                pixel.copy_from_slice(&[alpha / 2, alpha / 3, alpha / 4, alpha]);
            }
            let guard = (box_radius(sigma) * 3 + 1) as u32;
            let mut expected = Pixmap::new(width + guard * 2, height + guard * 2).unwrap();
            expected.draw_pixmap(
                guard as i32,
                guard as i32,
                original.as_ref(),
                &tiny_skia::PixmapPaint::default(),
                Transform::identity(),
                None,
            );
            blur(&mut expected, sigma);
            blur_transparent(&mut original, sigma);
            for y in 0..height {
                for x in 0..width {
                    let actual = original.pixel(x, y).unwrap();
                    let expected = expected.pixel(x + guard, y + guard).unwrap();
                    for (actual, expected) in [
                        (actual.red(), expected.red()),
                        (actual.green(), expected.green()),
                        (actual.blue(), expected.blue()),
                        (actual.alpha(), expected.alpha()),
                    ] {
                        assert!(
                            actual.abs_diff(expected) <= 2,
                            "{width}x{height}, sigma={sigma}, {x},{y}: {actual} vs {expected}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn alpha_blur_matches_the_full_color_blur() {
        for width in [1, 2, 7, 31] {
            for height in [1, 3, 10, 33] {
                for sigma in [0.0, 0.5, 2.0, 7.0, 20.0] {
                    let mut original = Pixmap::new(width, height).unwrap();
                    for (index, pixel) in original
                        .data_mut()
                        .as_chunks_mut::<4>()
                        .0
                        .iter_mut()
                        .enumerate()
                    {
                        let alpha = (index.wrapping_mul(77).wrapping_add(31) % 256) as u8;
                        pixel.copy_from_slice(&[alpha / 2, alpha / 3, alpha / 4, alpha]);
                    }
                    let mut full = original.clone();
                    let mut alpha = original;
                    blur(&mut full, sigma);
                    blur_alpha(&mut alpha, sigma);
                    assert!(
                        full.data()
                            .as_chunks::<4>()
                            .0
                            .iter()
                            .zip(alpha.data().as_chunks::<4>().0.iter())
                            .all(|(full, alpha)| full[3] == alpha[3]),
                        "{width}x{height}, sigma {sigma}"
                    );
                }
            }
        }
    }

    #[test]
    fn spreads_coverage_beyond_the_source_rect() {
        let mut pixmap = Pixmap::new(32, 32).expect("pixmap");
        let mut paint = Paint::default();
        paint.set_color(Color::from_rgba8(0, 0, 0, 255));
        pixmap.fill_rect(
            Rect::from_xywh(12.0, 12.0, 8.0, 8.0).expect("rect"),
            &paint,
            Transform::identity(),
            None,
        );

        let outside = |pixmap: &Pixmap| pixmap.data()[(6 * 32 + 6) * 4 + 3];
        assert_eq!(outside(&pixmap), 0);
        blur(&mut pixmap, 4.0);
        assert!(outside(&pixmap) > 0);
    }

    #[test]
    fn derives_the_browser_box_radius() {
        assert_eq!(box_radius(0.0), 0);
        assert!(box_radius(4.0) >= 3);
        assert_eq!(sigma_for_shadow_blur(10.0), 5.0);
    }

    #[test]
    fn parallel_blur_and_transparent_blur_match_sequential_results() {
        let (width, height) = (320u32, 256u32);
        let sigma = 6.0;
        let mut original = Pixmap::new(width, height).unwrap();
        for (index, pixel) in original
            .data_mut()
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .enumerate()
        {
            let alpha = (index.wrapping_mul(37).wrapping_add(19) % 256) as u8;
            pixel.copy_from_slice(&[alpha / 2, alpha / 3, alpha / 4, alpha]);
        }

        let mut parallel_opaque = original.clone();
        blur(&mut parallel_opaque, sigma);
        let mut seq_data = original.data().to_vec();
        let mut scratch = vec![0u8; seq_data.len()];
        let kernel = box_kernel(sigma);
        let mut sums = vec![[0u32; 4]; width as usize];
        for _ in 0..3 {
            box_blur_horizontal(
                &seq_data,
                &mut scratch,
                width as usize,
                height as usize,
                kernel,
            );
            box_blur_vertical(
                &scratch,
                &mut seq_data,
                width as usize,
                height as usize,
                kernel,
                &mut sums,
            );
        }
        assert_eq!(parallel_opaque.data(), &seq_data[..]);

        let mut parallel_trans = original.clone();
        blur_transparent(&mut parallel_trans, sigma);
        let guard = box_radius(sigma) * 2;
        let row_width = width as usize + guard * 2;
        let row_bytes = width as usize * 4;
        let column_width = height as usize + guard * 2;
        let max_line = row_width.max(column_width) * 4;
        let mut first = vec![0u8; max_line];
        let mut second = vec![0u8; max_line];
        let mut horizontal = vec![0u8; width as usize * height as usize * 4];
        for y in 0..height as usize {
            first[..row_width * 4].fill(0);
            let offset = y * row_bytes;
            first[guard * 4..guard * 4 + row_bytes]
                .copy_from_slice(&original.data()[offset..offset + row_bytes]);
            for _ in 0..3 {
                box_blur_horizontal(&first, &mut second, row_width, 1, kernel);
                std::mem::swap(&mut first, &mut second);
            }
            horizontal[offset..offset + row_bytes]
                .copy_from_slice(&first[guard * 4..guard * 4 + row_bytes]);
        }
        let mut seq_trans = original.clone();
        for x in 0..width as usize {
            first[..column_width * 4].fill(0);
            for y in 0..height as usize {
                let from = (y * width as usize + x) * 4;
                let to = (y + guard) * 4;
                first[to..to + 4].copy_from_slice(&horizontal[from..from + 4]);
            }
            for _ in 0..3 {
                box_blur_horizontal(&first, &mut second, column_width, 1, kernel);
                std::mem::swap(&mut first, &mut second);
            }
            for y in 0..height as usize {
                let from = (y + guard) * 4;
                let to = (y * width as usize + x) * 4;
                seq_trans.data_mut()[to..to + 4].copy_from_slice(&first[from..from + 4]);
            }
        }
        assert_eq!(parallel_trans.data(), seq_trans.data());
    }

    #[test]
    fn repeated_blurs_across_dimensions_reuse_scratch_and_match_output() {
        let make_pixmap = |width: u32, height: u32| {
            let mut pixmap = Pixmap::new(width, height).unwrap();
            for (index, pixel) in pixmap
                .data_mut()
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .enumerate()
            {
                let alpha = (index.wrapping_mul(53).wrapping_add(17) % 256) as u8;
                pixel.copy_from_slice(&[alpha / 2, alpha / 3, alpha / 4, alpha]);
            }
            pixmap
        };

        let small_src = make_pixmap(23, 17);
        let large_src = make_pixmap(320, 256);
        let bigger_src = make_pixmap(384, 288);

        let mut first_small = small_src.clone();
        blur(&mut first_small, 3.5);
        let mut first_small_trans = small_src.clone();
        blur_transparent(&mut first_small_trans, 3.5);
        let mut first_small_alpha = small_src.clone();
        blur_alpha(&mut first_small_alpha, 3.5);

        let mut first_large = large_src.clone();
        blur(&mut first_large, 5.0);
        let mut first_large_trans = large_src.clone();
        blur_transparent(&mut first_large_trans, 5.0);

        let mut bigger = bigger_src.clone();
        blur(&mut bigger, 4.0);
        let capacities_after_bigger = BLUR_SCRATCH.with_borrow(|bufs| {
            (
                bufs.data.capacity(),
                bufs.scratch.capacity(),
                bufs.transposed.capacity(),
            )
        });
        assert!(capacities_after_bigger.0 >= 384 * 288 * 4);
        assert!(capacities_after_bigger.1 >= 384 * 288 * 4);
        assert!(capacities_after_bigger.2 >= 384 * 288 * 4);

        let mut second_small = small_src.clone();
        blur(&mut second_small, 3.5);
        let mut second_small_trans = small_src.clone();
        blur_transparent(&mut second_small_trans, 3.5);
        let mut second_small_alpha = small_src;
        blur_alpha(&mut second_small_alpha, 3.5);

        let mut second_large = large_src.clone();
        blur(&mut second_large, 5.0);
        let mut second_large_trans = large_src;
        blur_transparent(&mut second_large_trans, 5.0);

        let capacities_after_reuse = BLUR_SCRATCH.with_borrow(|bufs| {
            (
                bufs.data.capacity(),
                bufs.scratch.capacity(),
                bufs.transposed.capacity(),
            )
        });
        assert_eq!(capacities_after_reuse, capacities_after_bigger);
        assert_eq!(second_small.data(), first_small.data());
        assert_eq!(second_small_trans.data(), first_small_trans.data());
        assert_eq!(second_small_alpha.data(), first_small_alpha.data());
        assert_eq!(second_large.data(), first_large.data());
        assert_eq!(second_large_trans.data(), first_large_trans.data());
    }
}
