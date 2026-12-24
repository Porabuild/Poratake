use super::*;

pub fn run(
    _path: PathBuf,
    _initial_max_decode_size: Option<(u32, u32)>,
    commands: Receiver<Command>,
    info_tx: smol::channel::Sender<Option<VideoInfo>>,
) {
    let _ = info_tx.try_send(None);
    while let Ok(Command::Frame(FrameCommand {
        position, reply, ..
    })) = commands.recv()
    {
        let _ = position;
        drop(reply);
    }
}
