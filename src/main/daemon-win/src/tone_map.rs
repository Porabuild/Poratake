use crate::display_color::{DisplayTransfer, TRANSFER_LEVELS};
use poratake_daemon_common::geometry::fit_rect;
use std::cell::Cell;
use std::ffi::CStr;
use std::sync::LazyLock;
use windows::Win32::Graphics::Direct3D::Fxc::{D3DCOMPILE_OPTIMIZATION_LEVEL3, D3DCompile};
use windows::Win32::Graphics::Direct3D::{D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, ID3DBlob};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_SHADER_RESOURCE, D3D11_BUFFER_DESC,
    D3D11_COMPARISON_NEVER, D3D11_CPU_ACCESS_WRITE, D3D11_FILTER_MIN_MAG_MIP_LINEAR,
    D3D11_MAP_WRITE_DISCARD, D3D11_MAPPED_SUBRESOURCE, D3D11_RENDER_TARGET_VIEW_DESC,
    D3D11_RENDER_TARGET_VIEW_DESC_0, D3D11_RTV_DIMENSION_TEXTURE2D, D3D11_SAMPLER_DESC,
    D3D11_SUBRESOURCE_DATA, D3D11_TEX2D_RTV, D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, D3D11_USAGE_DYNAMIC, D3D11_VIEWPORT, ID3D11Buffer, ID3D11Device,
    ID3D11DeviceContext, ID3D11PixelShader, ID3D11RenderTargetView, ID3D11SamplerState,
    ID3D11ShaderResourceView, ID3D11Texture2D, ID3D11VertexShader,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_R8G8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::core::PCSTR;

const TRANSFER_TEXTURE_WIDTH: u32 = TRANSFER_LEVELS as u32;

const SHADER_SOURCE: &str = r#"
Texture2D<float4> Source : register(t0);
Texture2D<float> Transfer : register(t1);
SamplerState Bilinear : register(s0);

cbuffer Params : register(b0)
{
    int2 Offset;
    float InverseWhiteScale;
    float Padding;
};

cbuffer FitParams : register(b1)
{
    float2 SourceOrigin;
    float2 SourceExtent;
    float2 TextureExtent;
    float FitInverseWhiteScale;
    float FitPadding;
    float2 DestOrigin;
    float2 DestExtent;
};

struct FitVertex
{
    float4 position : SV_POSITION;
    float2 unit : TEXCOORD0;
};

static const float3 Luma = float3(0.2126, 0.7152, 0.0722);
static const float3 YWeight = float3(0.18258588, 0.61423059, 0.06200706);
static const float3 CbWeight = float3(-0.10064373, -0.33857195, 0.43921569);
static const float3 CrWeight = float3(0.43921569, -0.39894216, -0.04027352);
static const float YOffset = 16.0 / 255.0;
static const float UvOffset = 128.0 / 255.0;

float LookupTransfer(float value)
{
    int index = (int)(sqrt(saturate(value)) * 4095.0 + 0.5);
    return Transfer.Load(int3(index, 0, 0)).r;
}

float3 ToneMap(float3 color, float inverseWhiteScale)
{
    float3 linearColor = max(color * inverseWhiteScale, 0.0);
    float luminance = dot(linearColor, Luma);

    if (luminance > 1.0)
    {
        linearColor *= 1.0 / luminance;
    }

    return float3(
        LookupTransfer(linearColor.r),
        LookupTransfer(linearColor.g),
        LookupTransfer(linearColor.b));
}

float3 EncodeRgb(float3 color, float inverseWhiteScale)
{
    if (inverseWhiteScale <= 0.0)
    {
        return color;
    }

    return ToneMap(color, inverseWhiteScale);
}

float RgbToY(float3 rgb)
{
    return saturate(dot(rgb, YWeight) + YOffset);
}

float2 RgbToUv(float3 rgb)
{
    return saturate(float2(dot(rgb, CbWeight), dot(rgb, CrWeight)) + UvOffset);
}

float2 TriangleCorner(uint id)
{
    return float2((id << 1) & 2, id & 2);
}

float4 VertexMain(uint id : SV_VertexID) : SV_POSITION
{
    float2 corner = TriangleCorner(id);
    return float4(corner * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
}

float4 PixelMain(float4 position : SV_POSITION) : SV_TARGET
{
    int3 coordinate = int3(int2(position.xy) + Offset, 0);
    return float4(EncodeRgb(Source.Load(coordinate).rgb, InverseWhiteScale), 1.0);
}

float PixelYMain(float4 position : SV_POSITION) : SV_TARGET
{
    int3 coordinate = int3(int2(position.xy) + Offset, 0);
    return RgbToY(EncodeRgb(Source.Load(coordinate).rgb, InverseWhiteScale));
}

float2 PixelUvMain(float4 position : SV_POSITION) : SV_TARGET
{
    uint texWidth;
    uint texHeight;
    Source.GetDimensions(texWidth, texHeight);
    float2 uv = (float2(int2(position.xy) * 2 + Offset) + 1.0) / float2(texWidth, texHeight);
    float3 sampled = Source.SampleLevel(Bilinear, uv, 0).rgb;
    return RgbToUv(EncodeRgb(sampled, InverseWhiteScale));
}

FitVertex FitVertexMain(uint id : SV_VertexID)
{
    float2 corner = TriangleCorner(id);
    FitVertex output;
    output.position = float4(corner * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
    output.unit = corner;
    return output;
}

float4 FitPixelMain(FitVertex input) : SV_TARGET
{
    float2 texel = SourceOrigin + input.unit * SourceExtent;
    float3 sampled = Source.SampleLevel(Bilinear, texel / TextureExtent, 0).rgb;
    return float4(EncodeRgb(sampled, FitInverseWhiteScale), 1.0);
}

float FitPixelYMain(FitVertex input) : SV_TARGET
{
    float2 texel = SourceOrigin + input.unit * SourceExtent;
    float3 sampled = Source.SampleLevel(Bilinear, texel / TextureExtent, 0).rgb;
    return RgbToY(EncodeRgb(sampled, FitInverseWhiteScale));
}

float2 FitPixelUvMain(float4 position : SV_POSITION) : SV_TARGET
{
    float2 blockMin = floor(position.xy) * 2.0;
    float2 blockMax = blockMin + 2.0;
    float2 destMax = DestOrigin + DestExtent;
    if (blockMax.x <= DestOrigin.x || blockMax.y <= DestOrigin.y ||
        blockMin.x >= destMax.x || blockMin.y >= destMax.y)
    {
        return float2(UvOffset, UvOffset);
    }

    float2 overlapMin = max(blockMin, DestOrigin);
    float2 overlapMax = min(blockMax, destMax);
    float2 sampleDest = 0.5 * (overlapMin + overlapMax);
    float2 unit = (sampleDest - DestOrigin) / DestExtent;
    float2 texel = SourceOrigin + unit * SourceExtent;
    float3 sampled = Source.SampleLevel(Bilinear, texel / TextureExtent, 0).rgb;
    return RgbToUv(EncodeRgb(sampled, FitInverseWhiteScale));
}
"#;

const LETTERBOX_COLOR: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
const NV12_LETTERBOX_Y: [f32; 4] = [16.0 / 255.0, 0.0, 0.0, 1.0];

#[repr(C)]
#[derive(Clone, Copy, PartialEq)]
struct Params {
    offset_x: i32,
    offset_y: i32,
    inverse_white_scale: f32,
    padding: f32,
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq)]
struct FitParams {
    source_origin: [f32; 2],
    source_extent: [f32; 2],
    texture_extent: [f32; 2],
    inverse_white_scale: f32,
    padding: f32,
    dest_origin: [f32; 2],
    dest_extent: [f32; 2],
}

fn compile(entry: &CStr, target: &CStr) -> Result<ID3DBlob, String> {
    let mut code = None;
    let mut errors = None;
    let result = unsafe {
        D3DCompile(
            SHADER_SOURCE.as_ptr() as *const _,
            SHADER_SOURCE.len(),
            None,
            None,
            None,
            PCSTR(entry.as_ptr() as *const u8),
            PCSTR(target.as_ptr() as *const u8),
            D3DCOMPILE_OPTIMIZATION_LEVEL3,
            0,
            &mut code,
            Some(&mut errors),
        )
    };

    if let Err(error) = result {
        let detail = errors
            .and_then(|blob| unsafe {
                let pointer = blob.GetBufferPointer() as *const u8;
                let length = blob.GetBufferSize();
                std::str::from_utf8(std::slice::from_raw_parts(pointer, length))
                    .ok()
                    .map(str::to_string)
            })
            .unwrap_or_else(|| error.to_string());
        return Err(detail);
    }

    code.ok_or_else(|| "Shader compiler produced no bytecode".to_string())
}

fn blob_bytes(blob: &ID3DBlob) -> &[u8] {
    unsafe {
        std::slice::from_raw_parts(blob.GetBufferPointer() as *const u8, blob.GetBufferSize())
    }
}

pub fn source_view(
    device: &ID3D11Device,
    source: &ID3D11Texture2D,
) -> Result<ID3D11ShaderResourceView, String> {
    let mut view = None;
    unsafe {
        device
            .CreateShaderResourceView(source, None, Some(&mut view))
            .map_err(|error| format!("Failed to view the captured frame: {error}"))?;
    }
    view.ok_or_else(|| "Captured frame view was not created".to_string())
}

pub fn target_view(
    device: &ID3D11Device,
    target: &ID3D11Texture2D,
) -> Result<ID3D11RenderTargetView, String> {
    let mut view = None;
    unsafe {
        device
            .CreateRenderTargetView(target, None, Some(&mut view))
            .map_err(|error| format!("Failed to view the encoder texture: {error}"))?;
    }
    view.ok_or_else(|| "Encoder texture view was not created".to_string())
}

#[derive(Clone)]
pub struct Nv12TargetViews {
    pub y: ID3D11RenderTargetView,
    pub uv: ID3D11RenderTargetView,
}

fn typed_target_view(
    device: &ID3D11Device,
    target: &ID3D11Texture2D,
    format: DXGI_FORMAT,
    plane: &str,
) -> Result<ID3D11RenderTargetView, String> {
    let descriptor = D3D11_RENDER_TARGET_VIEW_DESC {
        Format: format,
        ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D,
        Anonymous: D3D11_RENDER_TARGET_VIEW_DESC_0 {
            Texture2D: D3D11_TEX2D_RTV { MipSlice: 0 },
        },
    };
    let mut view = None;
    unsafe {
        device
            .CreateRenderTargetView(target, Some(&descriptor), Some(&mut view))
            .map_err(|error| format!("Failed to view the NV12 {plane} plane: {error}"))?;
    }
    view.ok_or_else(|| format!("NV12 {plane} plane view was not created"))
}

pub fn nv12_target_views(
    device: &ID3D11Device,
    target: &ID3D11Texture2D,
) -> Result<Nv12TargetViews, String> {
    Ok(Nv12TargetViews {
        y: typed_target_view(device, target, DXGI_FORMAT_R8_UNORM, "luma")?,
        uv: typed_target_view(device, target, DXGI_FORMAT_R8G8_UNORM, "chroma")?,
    })
}

fn transfer_view(
    device: &ID3D11Device,
    transfer: &DisplayTransfer,
) -> Result<ID3D11ShaderResourceView, String> {
    let descriptor = D3D11_TEXTURE2D_DESC {
        Width: TRANSFER_TEXTURE_WIDTH,
        Height: 1,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_R8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let initial = D3D11_SUBRESOURCE_DATA {
        pSysMem: transfer.inverse().as_ptr().cast(),
        SysMemPitch: TRANSFER_TEXTURE_WIDTH,
        SysMemSlicePitch: 0,
    };

    let mut texture = None;
    unsafe {
        device
            .CreateTexture2D(&descriptor, Some(&initial), Some(&mut texture))
            .map_err(|error| format!("Failed to create the display transfer: {error}"))?;
    }
    let texture: ID3D11Texture2D =
        texture.ok_or_else(|| "The display transfer texture was not created".to_string())?;

    let mut view = None;
    unsafe {
        device
            .CreateShaderResourceView(&texture, None, Some(&mut view))
            .map_err(|error| format!("Failed to view the display transfer: {error}"))?;
    }
    view.ok_or_else(|| "The display transfer view was not created".to_string())
}

struct CachedBytecode {
    tone_vs: Result<Vec<u8>, String>,
    tone_ps: Result<Vec<u8>, String>,
    tone_nv12_y_ps: Result<Vec<u8>, String>,
    tone_nv12_uv_ps: Result<Vec<u8>, String>,
    fit_vs: Result<Vec<u8>, String>,
    fit_ps: Result<Vec<u8>, String>,
    fit_nv12_y_ps: Result<Vec<u8>, String>,
    fit_nv12_uv_ps: Result<Vec<u8>, String>,
}

fn compile_bytes(entry: &CStr, target: &CStr) -> Result<Vec<u8>, String> {
    let blob = compile(entry, target)?;
    Ok(blob_bytes(&blob).to_vec())
}

static SHADER_CACHE: LazyLock<CachedBytecode> = LazyLock::new(|| CachedBytecode {
    tone_vs: compile_bytes(c"VertexMain", c"vs_5_0"),
    tone_ps: compile_bytes(c"PixelMain", c"ps_5_0"),
    tone_nv12_y_ps: compile_bytes(c"PixelYMain", c"ps_5_0"),
    tone_nv12_uv_ps: compile_bytes(c"PixelUvMain", c"ps_5_0"),
    fit_vs: compile_bytes(c"FitVertexMain", c"vs_5_0"),
    fit_ps: compile_bytes(c"FitPixelMain", c"ps_5_0"),
    fit_nv12_y_ps: compile_bytes(c"FitPixelYMain", c"ps_5_0"),
    fit_nv12_uv_ps: compile_bytes(c"FitPixelUvMain", c"ps_5_0"),
});

fn create_vertex_shader(
    device: &ID3D11Device,
    bytecode: Result<&[u8], &String>,
    label: &str,
) -> Result<ID3D11VertexShader, String> {
    let vertex_code = bytecode.map_err(Clone::clone)?;
    let mut vertex = None;
    unsafe {
        device
            .CreateVertexShader(vertex_code, None, Some(&mut vertex))
            .map_err(|error| format!("Failed to create {label} vertex shader: {error}"))?;
    }
    vertex.ok_or_else(|| format!("The {label} vertex shader was not created"))
}

fn create_pixel_shader(
    device: &ID3D11Device,
    bytecode: Result<&[u8], &String>,
    label: &str,
) -> Result<ID3D11PixelShader, String> {
    let pixel_code = bytecode.map_err(Clone::clone)?;
    let mut pixel = None;
    unsafe {
        device
            .CreatePixelShader(pixel_code, None, Some(&mut pixel))
            .map_err(|error| format!("Failed to create {label} pixel shader: {error}"))?;
    }
    pixel.ok_or_else(|| format!("The {label} pixel shader was not created"))
}

fn create_constants(
    device: &ID3D11Device,
    size: usize,
    label: &str,
) -> Result<ID3D11Buffer, String> {
    let descriptor = D3D11_BUFFER_DESC {
        ByteWidth: size as u32,
        Usage: D3D11_USAGE_DYNAMIC,
        BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
        CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
        MiscFlags: 0,
        StructureByteStride: 0,
    };
    let mut buffer = None;
    unsafe {
        device
            .CreateBuffer(&descriptor, None, Some(&mut buffer))
            .map_err(|error| format!("Failed to create {label} constants: {error}"))?;
    }
    buffer.ok_or_else(|| format!("The {label} constants were not created"))
}

unsafe fn upload_constants<T>(
    context: &ID3D11DeviceContext,
    buffer: &ID3D11Buffer,
    value: &T,
    label: &str,
) -> Result<(), String> {
    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    unsafe {
        context
            .Map(buffer, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))
            .map_err(|error| format!("Failed to update {label} constants: {error}"))?;
        std::ptr::copy_nonoverlapping(value, mapped.pData as *mut T, 1);
        context.Unmap(buffer, 0);
    }
    Ok(())
}

fn create_bilinear_sampler(
    device: &ID3D11Device,
    label: &str,
) -> Result<ID3D11SamplerState, String> {
    let descriptor = D3D11_SAMPLER_DESC {
        Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
        AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
        AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
        AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
        MaxAnisotropy: 1,
        ComparisonFunc: D3D11_COMPARISON_NEVER,
        MaxLOD: f32::MAX,
        ..Default::default()
    };
    let mut sampler = None;
    unsafe {
        device
            .CreateSamplerState(&descriptor, Some(&mut sampler))
            .map_err(|error| format!("Failed to create the {label} sampler: {error}"))?;
    }
    sampler.ok_or_else(|| format!("The {label} sampler was not created"))
}

pub struct ToneMapStage {
    vertex: ID3D11VertexShader,
    pixel: ID3D11PixelShader,
    pixel_nv12_y: ID3D11PixelShader,
    pixel_nv12_uv: ID3D11PixelShader,
    params: ID3D11Buffer,
    last_params: Cell<Option<Params>>,
    sampler: ID3D11SamplerState,
    transfer: Option<ID3D11ShaderResourceView>,
    inverse_white_scale: f32,
}

impl ToneMapStage {
    pub fn new(device: &ID3D11Device, transfer: &DisplayTransfer) -> Result<Self, String> {
        Self::new_optional(device, Some(transfer))
    }

    pub fn new_optional(
        device: &ID3D11Device,
        transfer: Option<&DisplayTransfer>,
    ) -> Result<Self, String> {
        let vertex = create_vertex_shader(device, SHADER_CACHE.tone_vs.as_deref(), "tone map")?;
        let pixel = create_pixel_shader(device, SHADER_CACHE.tone_ps.as_deref(), "tone map")?;
        let pixel_nv12_y = create_pixel_shader(
            device,
            SHADER_CACHE.tone_nv12_y_ps.as_deref(),
            "tone map NV12 luma",
        )?;
        let pixel_nv12_uv = create_pixel_shader(
            device,
            SHADER_CACHE.tone_nv12_uv_ps.as_deref(),
            "tone map NV12 chroma",
        )?;
        let sampler = create_bilinear_sampler(device, "tone map")?;
        let (transfer, inverse_white_scale) = match transfer {
            Some(transfer) => (
                Some(transfer_view(device, transfer)?),
                1.0 / transfer.white(),
            ),
            None => (None, 0.0),
        };

        Ok(Self {
            vertex,
            pixel,
            pixel_nv12_y,
            pixel_nv12_uv,
            params: create_constants(device, std::mem::size_of::<Params>(), "tone map")?,
            last_params: Cell::new(None),
            sampler,
            transfer,
            inverse_white_scale,
        })
    }

    fn bind_common(
        &self,
        context: &ID3D11DeviceContext,
        source: &ID3D11ShaderResourceView,
        offset: (u32, u32),
    ) -> Result<(), String> {
        let params = Params {
            offset_x: offset.0 as i32,
            offset_y: offset.1 as i32,
            inverse_white_scale: self.inverse_white_scale,
            padding: 0.0,
        };
        unsafe {
            if self.last_params.get() != Some(params) {
                upload_constants(context, &self.params, &params, "tone map")?;
                self.last_params.set(Some(params));
            }
            context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            context.IASetInputLayout(None);
            context.VSSetShader(&self.vertex, None);
            context.PSSetShaderResources(0, Some(&[Some(source.clone())]));
            if let Some(transfer) = &self.transfer {
                context.PSSetShaderResources(1, Some(&[Some(transfer.clone())]));
            }
            context.PSSetConstantBuffers(0, Some(&[Some(self.params.clone())]));
        }
        Ok(())
    }

    fn unbind_common(&self, context: &ID3D11DeviceContext) {
        unsafe {
            context.PSSetShaderResources(0, Some(&[None]));
            if self.transfer.is_some() {
                context.PSSetShaderResources(1, Some(&[None]));
            }
            context.OMSetRenderTargets(None, None);
        }
    }

    pub fn run(
        &self,
        context: &ID3D11DeviceContext,
        source: &ID3D11ShaderResourceView,
        target: &ID3D11RenderTargetView,
        offset: (u32, u32),
        size: (u32, u32),
    ) -> Result<(), String> {
        self.bind_common(context, source, offset)?;
        unsafe {
            context.OMSetRenderTargets(Some(&[Some(target.clone())]), None);
            context.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: size.0 as f32,
                Height: size.1 as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            }]));
            context.PSSetShader(&self.pixel, None);
            context.Draw(3, 0);
        }
        self.unbind_common(context);
        Ok(())
    }

    pub fn run_nv12(
        &self,
        context: &ID3D11DeviceContext,
        source: &ID3D11ShaderResourceView,
        target: &Nv12TargetViews,
        offset: (u32, u32),
        size: (u32, u32),
    ) -> Result<(), String> {
        self.bind_common(context, source, offset)?;
        unsafe {
            context.OMSetRenderTargets(Some(&[Some(target.y.clone())]), None);
            context.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: size.0 as f32,
                Height: size.1 as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            }]));
            context.PSSetShader(&self.pixel_nv12_y, None);
            context.Draw(3, 0);

            context.OMSetRenderTargets(Some(&[Some(target.uv.clone())]), None);
            context.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: (size.0 / 2) as f32,
                Height: (size.1 / 2) as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            }]));
            context.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            context.PSSetShader(&self.pixel_nv12_uv, None);
            context.Draw(3, 0);
        }
        self.unbind_common(context);
        Ok(())
    }
}

/// Scales a captured region into a fixed-size encoder texture, letterboxing
/// whatever does not fill it. A recorded window changes size while the video
/// dimensions cannot, so every window frame goes through this pass.
pub struct FitStage {
    vertex: ID3D11VertexShader,
    fullscreen_vertex: ID3D11VertexShader,
    pixel: ID3D11PixelShader,
    pixel_nv12_y: ID3D11PixelShader,
    pixel_nv12_uv: ID3D11PixelShader,
    params: ID3D11Buffer,
    last_params: Cell<Option<FitParams>>,
    sampler: ID3D11SamplerState,
    transfer: Option<ID3D11ShaderResourceView>,
    inverse_white_scale: f32,
}

impl FitStage {
    pub fn new(device: &ID3D11Device, transfer: Option<&DisplayTransfer>) -> Result<Self, String> {
        let vertex = create_vertex_shader(device, SHADER_CACHE.fit_vs.as_deref(), "fit")?;
        let fullscreen_vertex =
            create_vertex_shader(device, SHADER_CACHE.tone_vs.as_deref(), "fit NV12 chroma")?;
        let pixel = create_pixel_shader(device, SHADER_CACHE.fit_ps.as_deref(), "fit")?;
        let pixel_nv12_y = create_pixel_shader(
            device,
            SHADER_CACHE.fit_nv12_y_ps.as_deref(),
            "fit NV12 luma",
        )?;
        let pixel_nv12_uv = create_pixel_shader(
            device,
            SHADER_CACHE.fit_nv12_uv_ps.as_deref(),
            "fit NV12 chroma",
        )?;
        let sampler = create_bilinear_sampler(device, "fit")?;

        let (transfer, inverse_white_scale) = match transfer {
            Some(transfer) => (
                Some(transfer_view(device, transfer)?),
                1.0 / transfer.white(),
            ),
            None => (None, 0.0),
        };

        Ok(Self {
            vertex,
            fullscreen_vertex,
            pixel,
            pixel_nv12_y,
            pixel_nv12_uv,
            params: create_constants(device, std::mem::size_of::<FitParams>(), "fit")?,
            last_params: Cell::new(None),
            sampler,
            transfer,
            inverse_white_scale,
        })
    }

    pub fn set_transfer(
        &mut self,
        device: &ID3D11Device,
        transfer: Option<&DisplayTransfer>,
    ) -> Result<(), String> {
        let (view, inverse_white_scale) = match transfer {
            Some(transfer) => (
                Some(transfer_view(device, transfer)?),
                1.0 / transfer.white(),
            ),
            None => (None, 0.0),
        };
        self.transfer = view;
        self.inverse_white_scale = inverse_white_scale;
        self.last_params.set(None);
        Ok(())
    }

    pub fn run(
        &self,
        context: &ID3D11DeviceContext,
        source: &ID3D11ShaderResourceView,
        target: &ID3D11RenderTargetView,
        content: (u32, u32),
        texture: (u32, u32),
        frame: (u32, u32),
    ) -> Result<(), String> {
        self.run_region(context, source, target, (0, 0), content, texture, frame)
    }

    pub fn run_nv12(
        &self,
        context: &ID3D11DeviceContext,
        source: &ID3D11ShaderResourceView,
        target: &Nv12TargetViews,
        content: (u32, u32),
        texture: (u32, u32),
        frame: (u32, u32),
    ) -> Result<(), String> {
        self.run_region_nv12(context, source, target, (0, 0), content, texture, frame)
    }

    fn bind_fit_common(
        &self,
        context: &ID3D11DeviceContext,
        source: &ID3D11ShaderResourceView,
        params: FitParams,
    ) -> Result<(), String> {
        unsafe {
            if self.last_params.get() != Some(params) {
                upload_constants(context, &self.params, &params, "fit")?;
                self.last_params.set(Some(params));
            }
            context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            context.IASetInputLayout(None);
            context.PSSetShaderResources(0, Some(&[Some(source.clone())]));
            if let Some(transfer) = &self.transfer {
                context.PSSetShaderResources(1, Some(&[Some(transfer.clone())]));
            }
            context.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            context.PSSetConstantBuffers(1, Some(&[Some(self.params.clone())]));
        }
        Ok(())
    }

    fn unbind_fit_common(&self, context: &ID3D11DeviceContext) {
        unsafe {
            context.PSSetShaderResources(0, Some(&[None]));
            if self.transfer.is_some() {
                context.PSSetShaderResources(1, Some(&[None]));
            }
            context.OMSetRenderTargets(None, None);
        }
    }

    pub fn run_region(
        &self,
        context: &ID3D11DeviceContext,
        source: &ID3D11ShaderResourceView,
        target: &ID3D11RenderTargetView,
        origin: (u32, u32),
        content: (u32, u32),
        texture: (u32, u32),
        frame: (u32, u32),
    ) -> Result<(), String> {
        let fit = fit_rect(content, frame);
        if fit.width <= 0.0 || fit.height <= 0.0 {
            return Err("The captured window has no visible area".to_string());
        }

        let params = FitParams {
            source_origin: [origin.0 as f32, origin.1 as f32],
            source_extent: [content.0 as f32, content.1 as f32],
            texture_extent: [texture.0 as f32, texture.1 as f32],
            inverse_white_scale: self.inverse_white_scale,
            padding: 0.0,
            dest_origin: [fit.x as f32, fit.y as f32],
            dest_extent: [fit.width as f32, fit.height as f32],
        };

        let covers_full = fit.x <= 0.5
            && fit.y <= 0.5
            && fit.width >= frame.0 as f64 - 0.5
            && fit.height >= frame.1 as f64 - 0.5;
        self.bind_fit_common(context, source, params)?;
        unsafe {
            context.OMSetRenderTargets(Some(&[Some(target.clone())]), None);
            if !covers_full {
                context.ClearRenderTargetView(target, &LETTERBOX_COLOR);
            }
            context.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: fit.x as f32,
                TopLeftY: fit.y as f32,
                Width: fit.width as f32,
                Height: fit.height as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            }]));
            context.VSSetShader(&self.vertex, None);
            context.PSSetShader(&self.pixel, None);
            context.Draw(3, 0);
        }
        self.unbind_fit_common(context);

        Ok(())
    }

    pub fn run_region_nv12(
        &self,
        context: &ID3D11DeviceContext,
        source: &ID3D11ShaderResourceView,
        target: &Nv12TargetViews,
        origin: (u32, u32),
        content: (u32, u32),
        texture: (u32, u32),
        frame: (u32, u32),
    ) -> Result<(), String> {
        let fit = fit_rect(content, frame);
        if fit.width <= 0.0 || fit.height <= 0.0 {
            return Err("The captured window has no visible area".to_string());
        }

        let params = FitParams {
            source_origin: [origin.0 as f32, origin.1 as f32],
            source_extent: [content.0 as f32, content.1 as f32],
            texture_extent: [texture.0 as f32, texture.1 as f32],
            inverse_white_scale: self.inverse_white_scale,
            padding: 0.0,
            dest_origin: [fit.x as f32, fit.y as f32],
            dest_extent: [fit.width as f32, fit.height as f32],
        };

        let covers_full = fit.x <= 0.5
            && fit.y <= 0.5
            && fit.width >= frame.0 as f64 - 0.5
            && fit.height >= frame.1 as f64 - 0.5;
        self.bind_fit_common(context, source, params)?;
        unsafe {
            context.OMSetRenderTargets(Some(&[Some(target.y.clone())]), None);
            if !covers_full {
                context.ClearRenderTargetView(&target.y, &NV12_LETTERBOX_Y);
            }
            context.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: fit.x as f32,
                TopLeftY: fit.y as f32,
                Width: fit.width as f32,
                Height: fit.height as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            }]));
            context.VSSetShader(&self.vertex, None);
            context.PSSetShader(&self.pixel_nv12_y, None);
            context.Draw(3, 0);

            context.OMSetRenderTargets(Some(&[Some(target.uv.clone())]), None);
            context.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: (frame.0 / 2) as f32,
                Height: (frame.1 / 2) as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            }]));
            context.VSSetShader(&self.fullscreen_vertex, None);
            context.PSSetShader(&self.pixel_nv12_uv, None);
            context.Draw(3, 0);
        }
        self.unbind_fit_common(context);

        Ok(())
    }
}

#[cfg(test)]
mod gpu_tests {
    use super::{FitStage, ToneMapStage};
    use crate::display_color::{DisplayTransfer, probe_samples};
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_11_0};
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_READ,
        D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE,
        D3D11_SDK_VERSION, D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
        D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Resource,
        ID3D11Texture2D,
    };
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_FORMAT_R16G16B16A16_FLOAT,
        DXGI_SAMPLE_DESC,
    };

    const SOURCE_WIDTH: u32 = 4;
    const SOURCE_HEIGHT: u32 = 2;
    const CROP_WIDTH: u32 = 2;
    const CROP_HEIGHT: u32 = 2;
    const CROP_X: u32 = 1;
    const CROP_Y: u32 = 0;
    const WHITE_SCALE: f32 = 2.5;

    fn f32_to_half(value: f32) -> u16 {
        let bits = value.to_bits();
        let sign = ((bits >> 16) & 0x8000) as u16;
        let exponent = ((bits >> 23) & 0xff) as i32 - 127 + 15;
        let mantissa = bits & 0x007f_ffff;

        if exponent <= 0 {
            return sign;
        }
        if exponent >= 0x1f {
            return sign | 0x7c00;
        }
        sign | ((exponent as u16) << 10) | ((mantissa >> 13) as u16)
    }

    fn create_device() -> Option<(ID3D11Device, ID3D11DeviceContext)> {
        let mut device = None;
        let mut context = None;
        let result = unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        };
        result.ok()?;
        Some((device?, context?))
    }

    fn source_pixels() -> Vec<[f32; 4]> {
        vec![
            [0.0, 0.0, 0.0, 1.0],
            [0.25, 0.5, 0.75, 1.0],
            [2.5, 2.5, 2.5, 1.0],
            [1.0, 0.0, 0.0, 1.0],
            [6.0, 1.0, 0.25, 1.0],
            [0.125, 0.125, 0.125, 1.0],
            [-1.0, 0.5, 3.0, 1.0],
            [2.0, 2.0, 0.0, 1.0],
        ]
    }

    #[test]
    fn shader_compiles_and_matches_the_reference_on_a_real_device() {
        assert_tone_map_matches(&DisplayTransfer::from_reported_white(WHITE_SCALE));
    }

    #[test]
    fn shader_matches_a_calibrated_gamma_display() {
        let samples = probe_samples(2.4, 6.0);
        let transfer = DisplayTransfer::from_probe(&samples).expect("gamma transfer");
        assert_tone_map_matches(&transfer);
    }

    fn assert_tone_map_matches(transfer: &DisplayTransfer) {
        let Some((device, context)) = create_device() else {
            eprintln!("skipping: no D3D11 WARP device available");
            return;
        };

        let stage = ToneMapStage::new(&device, transfer).expect("tone map stage");

        let pixels = source_pixels();
        let halves: Vec<u16> = pixels
            .iter()
            .flat_map(|pixel| pixel.iter().map(|channel| f32_to_half(*channel)))
            .collect();

        let source_descriptor = D3D11_TEXTURE2D_DESC {
            Width: SOURCE_WIDTH,
            Height: SOURCE_HEIGHT,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let initial = D3D11_SUBRESOURCE_DATA {
            pSysMem: halves.as_ptr() as *const _,
            SysMemPitch: SOURCE_WIDTH * 8,
            SysMemSlicePitch: 0,
        };
        let mut source = None;
        unsafe {
            device
                .CreateTexture2D(&source_descriptor, Some(&initial), Some(&mut source))
                .expect("source texture");
        }
        let source: ID3D11Texture2D = source.expect("source texture");

        let target_descriptor = D3D11_TEXTURE2D_DESC {
            Width: CROP_WIDTH,
            Height: CROP_HEIGHT,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            ..source_descriptor
        };
        let mut target = None;
        unsafe {
            device
                .CreateTexture2D(&target_descriptor, None, Some(&mut target))
                .expect("target texture");
        }
        let target: ID3D11Texture2D = target.expect("target texture");

        let source_view = super::source_view(&device, &source).expect("source view");
        let target_view = super::target_view(&device, &target).expect("target view");
        stage
            .run(
                &context,
                &source_view,
                &target_view,
                (CROP_X, CROP_Y),
                (CROP_WIDTH, CROP_HEIGHT),
            )
            .expect("tone map dispatch");

        let staging_descriptor = D3D11_TEXTURE2D_DESC {
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..target_descriptor
        };
        let mut staging = None;
        unsafe {
            device
                .CreateTexture2D(&staging_descriptor, None, Some(&mut staging))
                .expect("staging texture");
        }
        let staging: ID3D11Texture2D = staging.expect("staging texture");
        let staging_resource: ID3D11Resource = staging.clone().into();
        let target_resource: ID3D11Resource = target.clone().into();
        unsafe {
            context.CopyResource(&staging_resource, &target_resource);
            context.Flush();
        }

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            context
                .Map(&staging_resource, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .expect("map staging");
        }
        let bytes = unsafe {
            std::slice::from_raw_parts(
                mapped.pData as *const u8,
                (mapped.RowPitch * CROP_HEIGHT) as usize,
            )
        };

        let mut mismatches = Vec::new();
        for y in 0..CROP_HEIGHT {
            for x in 0..CROP_WIDTH {
                let source_index = ((y + CROP_Y) * SOURCE_WIDTH + (x + CROP_X)) as usize;
                let pixel = pixels[source_index];
                let expected = transfer.encode(pixel[0], pixel[1], pixel[2]);
                let offset = (y * mapped.RowPitch + x * 4) as usize;
                let actual = [bytes[offset + 2], bytes[offset + 1], bytes[offset]];

                for channel in 0..3 {
                    if expected[channel].abs_diff(actual[channel]) > 1 {
                        mismatches.push(format!(
                            "({x},{y}) source {pixel:?} expected {expected:?} gpu {actual:?}"
                        ));
                        break;
                    }
                }
            }
        }

        unsafe {
            context.Unmap(&staging_resource, 0);
        }

        assert!(mismatches.is_empty(), "{}", mismatches.join("; "));
    }

    fn bgra_texture(
        device: &ID3D11Device,
        width: u32,
        height: u32,
        pixels: &[u8],
    ) -> ID3D11Texture2D {
        let descriptor = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let initial = D3D11_SUBRESOURCE_DATA {
            pSysMem: pixels.as_ptr() as *const _,
            SysMemPitch: width * 4,
            SysMemSlicePitch: 0,
        };
        let mut texture = None;
        unsafe {
            device
                .CreateTexture2D(&descriptor, Some(&initial), Some(&mut texture))
                .expect("source texture");
        }
        texture.expect("source texture")
    }

    fn render_target(device: &ID3D11Device, width: u32, height: u32) -> ID3D11Texture2D {
        let descriptor = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut texture = None;
        unsafe {
            device
                .CreateTexture2D(&descriptor, None, Some(&mut texture))
                .expect("target texture");
        }
        texture.expect("target texture")
    }

    fn read_back(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        texture: &ID3D11Texture2D,
        width: u32,
        height: u32,
    ) -> Vec<[u8; 3]> {
        let mut descriptor = D3D11_TEXTURE2D_DESC::default();
        unsafe { texture.GetDesc(&mut descriptor) };
        let staging_descriptor = D3D11_TEXTURE2D_DESC {
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..descriptor
        };
        let mut staging = None;
        unsafe {
            device
                .CreateTexture2D(&staging_descriptor, None, Some(&mut staging))
                .expect("staging texture");
        }
        let staging: ID3D11Texture2D = staging.expect("staging texture");
        let staging_resource: ID3D11Resource = staging.clone().into();
        let source_resource: ID3D11Resource = texture.clone().into();
        unsafe {
            context.CopyResource(&staging_resource, &source_resource);
            context.Flush();
        }

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            context
                .Map(&staging_resource, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .expect("map staging");
        }
        let bytes = unsafe {
            std::slice::from_raw_parts(
                mapped.pData as *const u8,
                (mapped.RowPitch * height) as usize,
            )
        };
        let mut read = Vec::with_capacity((width * height) as usize);
        for y in 0..height {
            for x in 0..width {
                let offset = (y * mapped.RowPitch + x * 4) as usize;
                read.push([bytes[offset + 2], bytes[offset + 1], bytes[offset]]);
            }
        }
        unsafe {
            context.Unmap(&staging_resource, 0);
        }
        read
    }

    #[test]
    fn fit_shader_keeps_an_unresized_window_pixel_exact() {
        let Some((device, context)) = create_device() else {
            eprintln!("skipping: no D3D11 WARP device available");
            return;
        };

        let pixels: Vec<u8> = vec![
            10, 20, 30, 255, 40, 50, 60, 255, 70, 80, 90, 255, 100, 110, 120, 255,
        ];
        let source = bgra_texture(&device, 2, 2, &pixels);
        let target = render_target(&device, 2, 2);
        let stage = FitStage::new(&device, None).expect("fit stage");

        stage
            .run(
                &context,
                &super::source_view(&device, &source).expect("source view"),
                &super::target_view(&device, &target).expect("target view"),
                (2, 2),
                (2, 2),
                (2, 2),
            )
            .expect("fit dispatch");

        let read = read_back(&device, &context, &target, 2, 2);
        let expected: Vec<[u8; 3]> = pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|pixel| [pixel[2], pixel[1], pixel[0]])
            .collect();

        assert_eq!(read, expected);
    }

    #[test]
    fn fit_shader_letterboxes_a_window_that_no_longer_fills_the_frame() {
        let Some((device, context)) = create_device() else {
            eprintln!("skipping: no D3D11 WARP device available");
            return;
        };

        let pixels: Vec<u8> = vec![
            10, 20, 30, 255, 40, 50, 60, 255, 70, 80, 90, 255, 100, 110, 120, 255,
        ];
        let source = bgra_texture(&device, 2, 2, &pixels);
        let target = render_target(&device, 4, 2);
        let stage = FitStage::new(&device, None).expect("fit stage");

        stage
            .run(
                &context,
                &super::source_view(&device, &source).expect("source view"),
                &super::target_view(&device, &target).expect("target view"),
                (2, 2),
                (2, 2),
                (4, 2),
            )
            .expect("fit dispatch");

        let read = read_back(&device, &context, &target, 4, 2);
        let black = [0u8, 0, 0];

        assert_eq!(read[0], black);
        assert_eq!(read[3], black);
        assert_eq!(read[4], black);
        assert_eq!(read[7], black);
        assert_eq!(read[1], [30, 20, 10]);
        assert_eq!(read[2], [60, 50, 40]);
        assert_eq!(read[5], [90, 80, 70]);
        assert_eq!(read[6], [120, 110, 100]);
    }

    #[test]
    fn fit_shader_tone_maps_an_hdr_window() {
        let Some((device, context)) = create_device() else {
            eprintln!("skipping: no D3D11 WARP device available");
            return;
        };

        let pixels = source_pixels();
        let halves: Vec<u16> = pixels
            .iter()
            .flat_map(|pixel| pixel.iter().map(|channel| f32_to_half(*channel)))
            .collect();
        let descriptor = D3D11_TEXTURE2D_DESC {
            Width: SOURCE_WIDTH,
            Height: SOURCE_HEIGHT,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let initial = D3D11_SUBRESOURCE_DATA {
            pSysMem: halves.as_ptr() as *const _,
            SysMemPitch: SOURCE_WIDTH * 8,
            SysMemSlicePitch: 0,
        };
        let mut source = None;
        unsafe {
            device
                .CreateTexture2D(&descriptor, Some(&initial), Some(&mut source))
                .expect("source texture");
        }
        let source: ID3D11Texture2D = source.expect("source texture");
        let target = render_target(&device, SOURCE_WIDTH, SOURCE_HEIGHT);
        let transfer = DisplayTransfer::from_reported_white(WHITE_SCALE);
        let stage = FitStage::new(&device, Some(&transfer)).expect("fit stage");

        stage
            .run(
                &context,
                &super::source_view(&device, &source).expect("source view"),
                &super::target_view(&device, &target).expect("target view"),
                (SOURCE_WIDTH, SOURCE_HEIGHT),
                (SOURCE_WIDTH, SOURCE_HEIGHT),
                (SOURCE_WIDTH, SOURCE_HEIGHT),
            )
            .expect("fit dispatch");

        let read = read_back(&device, &context, &target, SOURCE_WIDTH, SOURCE_HEIGHT);
        let mut mismatches = Vec::new();
        for (index, pixel) in pixels.iter().enumerate() {
            let expected = transfer.encode(pixel[0], pixel[1], pixel[2]);
            let actual = read[index];
            if (0..3).any(|channel| expected[channel].abs_diff(actual[channel]) > 1) {
                mismatches.push(format!("{index}: expected {expected:?} gpu {actual:?}"));
            }
        }

        assert!(mismatches.is_empty(), "{}", mismatches.join("; "));
    }

    fn nv12_render_target(device: &ID3D11Device, width: u32, height: u32) -> ID3D11Texture2D {
        let descriptor = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut texture = None;
        unsafe {
            device
                .CreateTexture2D(&descriptor, None, Some(&mut texture))
                .expect("nv12 target texture");
        }
        texture.expect("nv12 target texture")
    }

    fn read_back_nv12(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        texture: &ID3D11Texture2D,
        width: u32,
        height: u32,
    ) -> (Vec<u8>, Vec<[u8; 2]>) {
        let mut descriptor = D3D11_TEXTURE2D_DESC::default();
        unsafe { texture.GetDesc(&mut descriptor) };
        let staging_descriptor = D3D11_TEXTURE2D_DESC {
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..descriptor
        };
        let mut staging = None;
        unsafe {
            device
                .CreateTexture2D(&staging_descriptor, None, Some(&mut staging))
                .expect("nv12 staging texture");
        }
        let staging: ID3D11Texture2D = staging.expect("nv12 staging texture");
        let staging_resource: ID3D11Resource = staging.clone().into();
        let source_resource: ID3D11Resource = texture.clone().into();
        unsafe {
            context.CopyResource(&staging_resource, &source_resource);
            context.Flush();
        }

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            context
                .Map(&staging_resource, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .expect("map nv12 staging");
        }
        let total_rows = height + height / 2;
        let bytes = unsafe {
            std::slice::from_raw_parts(
                mapped.pData as *const u8,
                (mapped.RowPitch * total_rows) as usize,
            )
        };
        let mut y_plane = Vec::with_capacity((width * height) as usize);
        for y in 0..height {
            let row = (y * mapped.RowPitch) as usize;
            y_plane.extend_from_slice(&bytes[row..row + width as usize]);
        }
        let mut uv_plane = Vec::with_capacity(((width / 2) * (height / 2)) as usize);
        for y in 0..height / 2 {
            let row = ((height + y) * mapped.RowPitch) as usize;
            for x in 0..width / 2 {
                let offset = row + (x * 2) as usize;
                uv_plane.push([bytes[offset], bytes[offset + 1]]);
            }
        }
        unsafe {
            context.Unmap(&staging_resource, 0);
        }
        (y_plane, uv_plane)
    }

    fn expected_bt709_y(rgb: [u8; 3]) -> u8 {
        let r = rgb[0] as f64 / 255.0;
        let g = rgb[1] as f64 / 255.0;
        let b = rgb[2] as f64 / 255.0;
        (16.0 + 219.0 * (0.2126 * r + 0.7152 * g + 0.0722 * b))
            .clamp(0.0, 255.0)
            .round() as u8
    }

    fn expected_bt709_uv(rgb: [f64; 3]) -> [u8; 2] {
        let y = 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
        let cb = (128.0 + 224.0 * ((rgb[2] - y) / 1.8556))
            .clamp(0.0, 255.0)
            .round() as u8;
        let cr = (128.0 + 224.0 * ((rgb[0] - y) / 1.5748))
            .clamp(0.0, 255.0)
            .round() as u8;
        [cb, cr]
    }

    #[test]
    fn nv12_tone_map_matches_bt709_studio_reference() {
        let Some((device, context)) = create_device() else {
            eprintln!("skipping: no D3D11 WARP device available");
            return;
        };
        let transfer = DisplayTransfer::from_reported_white(WHITE_SCALE);
        let stage = ToneMapStage::new(&device, &transfer).expect("tone map stage");
        let pixels = source_pixels();
        let halves: Vec<u16> = pixels
            .iter()
            .flat_map(|pixel| pixel.iter().map(|channel| f32_to_half(*channel)))
            .collect();
        let source_descriptor = D3D11_TEXTURE2D_DESC {
            Width: SOURCE_WIDTH,
            Height: SOURCE_HEIGHT,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let initial = D3D11_SUBRESOURCE_DATA {
            pSysMem: halves.as_ptr() as *const _,
            SysMemPitch: SOURCE_WIDTH * 8,
            SysMemSlicePitch: 0,
        };
        let mut source = None;
        unsafe {
            device
                .CreateTexture2D(&source_descriptor, Some(&initial), Some(&mut source))
                .expect("source texture");
        }
        let source: ID3D11Texture2D = source.expect("source texture");
        let target = nv12_render_target(&device, CROP_WIDTH, CROP_HEIGHT);
        let views = super::nv12_target_views(&device, &target).expect("nv12 views");

        stage
            .run_nv12(
                &context,
                &super::source_view(&device, &source).expect("source view"),
                &views,
                (CROP_X, CROP_Y),
                (CROP_WIDTH, CROP_HEIGHT),
            )
            .expect("nv12 tone map");

        let (y_plane, uv_plane) =
            read_back_nv12(&device, &context, &target, CROP_WIDTH, CROP_HEIGHT);
        let mut linear_avg = [0.0_f32; 3];
        for y in 0..CROP_HEIGHT {
            for x in 0..CROP_WIDTH {
                let source_index = ((y + CROP_Y) * SOURCE_WIDTH + (x + CROP_X)) as usize;
                let pixel = pixels[source_index];
                let encoded = transfer.encode(pixel[0], pixel[1], pixel[2]);
                let expected_y = expected_bt709_y(encoded);
                let actual_y = y_plane[(y * CROP_WIDTH + x) as usize];
                assert!(
                    actual_y.abs_diff(expected_y) <= 1,
                    "({x},{y}) expected Y={expected_y} got {actual_y}"
                );
                for channel in 0..3 {
                    linear_avg[channel] += pixel[channel] / 4.0;
                }
            }
        }
        let encoded_avg = transfer.encode(linear_avg[0], linear_avg[1], linear_avg[2]);
        let expected_uv = expected_bt709_uv([
            encoded_avg[0] as f64 / 255.0,
            encoded_avg[1] as f64 / 255.0,
            encoded_avg[2] as f64 / 255.0,
        ]);
        assert!(uv_plane[0][0].abs_diff(expected_uv[0]) <= 1);
        assert!(uv_plane[0][1].abs_diff(expected_uv[1]) <= 1);
    }

    #[test]
    fn nv12_sdr_passthrough_matches_bt709_studio_reference() {
        let Some((device, context)) = create_device() else {
            eprintln!("skipping: no D3D11 WARP device available");
            return;
        };
        let pixels: Vec<u8> = vec![
            0, 0, 255, 255, 0, 255, 0, 255, 255, 0, 0, 255, 255, 255, 255, 255,
        ];
        let source = bgra_texture(&device, 2, 2, &pixels);
        let target = nv12_render_target(&device, 2, 2);
        let stage = ToneMapStage::new_optional(&device, None).expect("sdr nv12 stage");
        let views = super::nv12_target_views(&device, &target).expect("nv12 views");

        stage
            .run_nv12(
                &context,
                &super::source_view(&device, &source).expect("source view"),
                &views,
                (0, 0),
                (2, 2),
            )
            .expect("sdr nv12 pass");

        let (y_plane, uv_plane) = read_back_nv12(&device, &context, &target, 2, 2);
        let rgbs = [[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 255]];
        let mut avg = [0.0_f64; 3];
        for (index, rgb) in rgbs.iter().enumerate() {
            assert!(y_plane[index].abs_diff(expected_bt709_y(*rgb)) <= 1);
            for channel in 0..3 {
                avg[channel] += rgb[channel] as f64 / (255.0 * 4.0);
            }
        }
        let expected_uv = expected_bt709_uv(avg);
        assert!(uv_plane[0][0].abs_diff(expected_uv[0]) <= 1);
        assert!(uv_plane[0][1].abs_diff(expected_uv[1]) <= 1);
    }

    #[test]
    fn nv12_fit_shader_letterboxes_with_studio_black_and_exact_chroma() {
        let Some((device, context)) = create_device() else {
            eprintln!("skipping: no D3D11 WARP device available");
            return;
        };
        let pixels: Vec<u8> = vec![
            0, 0, 255, 255, 255, 0, 0, 255, 0, 0, 255, 255, 255, 0, 0, 255,
        ];
        let source = bgra_texture(&device, 2, 2, &pixels);
        let target = nv12_render_target(&device, 4, 2);
        let stage = FitStage::new(&device, None).expect("fit stage");
        let views = super::nv12_target_views(&device, &target).expect("nv12 views");

        stage
            .run_nv12(
                &context,
                &super::source_view(&device, &source).expect("source view"),
                &views,
                (2, 2),
                (2, 2),
                (4, 2),
            )
            .expect("fit nv12");

        let (y_plane, uv_plane) = read_back_nv12(&device, &context, &target, 4, 2);
        assert_eq!(y_plane[0], 16);
        assert_eq!(y_plane[3], 16);
        assert_eq!(y_plane[4], 16);
        assert_eq!(y_plane[7], 16);
        assert!(y_plane[1].abs_diff(expected_bt709_y([255, 0, 0])) <= 1);
        assert!(y_plane[2].abs_diff(expected_bt709_y([0, 0, 255])) <= 1);

        let red_uv = expected_bt709_uv([1.0, 0.0, 0.0]);
        let blue_uv = expected_bt709_uv([0.0, 0.0, 1.0]);
        assert!(uv_plane[0][0].abs_diff(red_uv[0]) <= 1);
        assert!(uv_plane[0][1].abs_diff(red_uv[1]) <= 1);
        assert!(uv_plane[1][0].abs_diff(blue_uv[0]) <= 1);
        assert!(uv_plane[1][1].abs_diff(blue_uv[1]) <= 1);
    }
}
