use std::future::{Future, poll_fn};
use std::os::fd::OwnedFd;
use std::pin::pin;
use std::task::Poll;
use std::time::Duration;

use ashpd::desktop::screencast::{
    CursorMode, OpenPipeWireRemoteOptions, Screencast, SelectSourcesOptions, SourceType,
    StartCastOptions, Stream,
};
use ashpd::desktop::{CreateSessionOptions, PersistMode, ResponseError, Session};
use ashpd::{PortalError, zbus};

use super::error::ScreencastError;
use super::outputs::{
    WaylandOutput, enrich_streams_with_outputs, list_outputs, select_stream_index,
};
use super::restore_token::RestoreTokens;
use super::source::{
    CaptureCursor, SourceKind, SourceRequest, StreamInfo, logical_size, position, resolve_cursor,
};

const PORTAL_STEP_TIMEOUT: Duration = Duration::from_secs(10);
const PORTAL_USER_TIMEOUT: Duration = Duration::from_secs(60);
const CURSOR_MODES_VERSION: u32 = 2;
const PERSISTENCE_VERSION: u32 = 4;
const SERVICE_UNKNOWN: &str = "org.freedesktop.DBus.Error.ServiceUnknown";

pub struct PortalSession(Session<Screencast>);

pub struct SharedSource {
    pub session: PortalSession,
    pub info: StreamInfo,
    pub remote: OwnedFd,
}

pub struct SharedAllSources {
    pub session: PortalSession,
    pub streams: Vec<StreamInfo>,
    pub remote: OwnedFd,
}

struct Negotiated {
    session: Session<Screencast>,
    streams: Vec<StreamInfo>,
    selected_index: usize,
    remote: OwnedFd,
    restore_token: Option<String>,
}

impl PortalSession {
    pub fn share(
        request: SourceRequest,
        tokens: &RestoreTokens,
    ) -> Result<SharedSource, ScreencastError> {
        let negotiated = Self::share_with_restore(request, false, tokens)?;
        let info = negotiated
            .streams
            .get(negotiated.selected_index)
            .copied()
            .ok_or_else(|| ScreencastError::Portal("no source was shared".into()))?;
        Ok(SharedSource {
            session: PortalSession(negotiated.session),
            info,
            remote: negotiated.remote,
        })
    }

    pub fn share_all(
        request: SourceRequest,
        tokens: &RestoreTokens,
    ) -> Result<SharedAllSources, ScreencastError> {
        let negotiated = Self::share_with_restore(request, true, tokens)?;
        Ok(SharedAllSources {
            session: PortalSession(negotiated.session),
            streams: negotiated.streams,
            remote: negotiated.remote,
        })
    }

    fn share_with_restore(
        request: SourceRequest,
        multiple: bool,
        tokens: &RestoreTokens,
    ) -> Result<Negotiated, ScreencastError> {
        let stored = tokens.load(request.kind).unwrap_or_else(|error| {
            eprintln!("[screencast] could not read the restore token: {error}");
            None
        });
        let first = async_io::block_on(negotiate(request, multiple, stored.as_deref()));
        let outcome = match first {
            Err(error) if stored.is_some() && should_retry_without_token(&error) => {
                eprintln!("[screencast] retrying without the stored restore token: {error}");
                async_io::block_on(negotiate(request, multiple, None))
            }
            outcome => outcome,
        };
        let restore_token = outcome
            .as_ref()
            .ok()
            .and_then(|negotiated| negotiated.restore_token.as_deref());
        if let Err(error) = tokens.store(request.kind, restore_token) {
            eprintln!("[screencast] could not save the restore token: {error}");
        }
        outcome
    }
}

impl Drop for PortalSession {
    fn drop(&mut self) {
        if let Err(error) = async_io::block_on(bounded("closing the session", self.0.close())) {
            eprintln!("[screencast] {error}");
        }
    }
}

async fn negotiate(
    request: SourceRequest,
    multiple: bool,
    restore_token: Option<&str>,
) -> Result<Negotiated, ScreencastError> {
    let proxy = bounded("connecting to the portal", Screencast::new()).await?;
    let source_types = bounded("listing source types", proxy.available_source_types()).await?;
    if !source_types.contains(portal_source(request.kind)) {
        return Err(ScreencastError::Unsupported(format!(
            "{} sources",
            request.kind.id()
        )));
    }
    let cursor = cursor_mode(&proxy, request.cursor).await?;
    let session = bounded(
        "creating a session",
        proxy.create_session(CreateSessionOptions::default()),
    )
    .await?;
    match start(
        &proxy,
        &session,
        request.kind,
        multiple,
        request.target,
        cursor,
        restore_token,
    )
    .await
    {
        Ok((streams, selected_index, remote, restore_token)) => Ok(Negotiated {
            session,
            streams,
            selected_index,
            remote,
            restore_token,
        }),
        Err(error) => {
            if let Err(close) = bounded("closing the session", session.close()).await {
                eprintln!("[screencast] {close}");
            }
            Err(error)
        }
    }
}

async fn start(
    proxy: &Screencast,
    session: &Session<Screencast>,
    kind: SourceKind,
    multiple: bool,
    target: Option<poratake_daemon_common::geometry::CaptureRect>,
    cursor: Option<CaptureCursor>,
    restore_token: Option<&str>,
) -> Result<(Vec<StreamInfo>, usize, OwnedFd, Option<String>), ScreencastError> {
    let mut options = SelectSourcesOptions::default()
        .set_sources(portal_source(kind))
        .set_multiple(multiple)
        .set_cursor_mode(cursor.map(portal_cursor));
    if proxy.version() >= PERSISTENCE_VERSION {
        options = options
            .set_persist_mode(PersistMode::ExplicitlyRevoked)
            .set_restore_token(restore_token);
    }
    bounded_with(
        "selecting sources",
        PORTAL_USER_TIMEOUT,
        proxy.select_sources(session, options),
    )
    .await?
    .response()
    .map_err(portal_error)?;
    let streams = bounded_with(
        "waiting for the sharing selection",
        PORTAL_USER_TIMEOUT,
        proxy.start(session, None, StartCastOptions::default()),
    )
    .await?
    .response()
    .map_err(portal_error)?;
    let mut infos: Vec<StreamInfo> = streams.streams().iter().map(stream_info).collect();
    if infos.is_empty() {
        return Err(ScreencastError::Portal("no source was shared".into()));
    }
    if should_enrich_with_outputs(kind) {
        let outputs: Vec<WaylandOutput> = list_outputs();
        enrich_streams_with_outputs(&mut infos, &outputs);
    }
    let selected_index = select_stream_index(&infos, target);
    let remote = bounded(
        "opening the PipeWire remote",
        proxy.open_pipe_wire_remote(session, OpenPipeWireRemoteOptions::default()),
    )
    .await?;
    Ok((
        infos,
        selected_index,
        remote,
        streams.restore_token().map(str::to_owned),
    ))
}

async fn cursor_mode(
    proxy: &Screencast,
    preferred: CaptureCursor,
) -> Result<Option<CaptureCursor>, ScreencastError> {
    if proxy.version() < CURSOR_MODES_VERSION {
        return Ok(None);
    }
    let available = bounded("listing cursor modes", proxy.available_cursor_modes()).await?;
    Ok(resolve_cursor(preferred, |cursor| {
        available.contains(portal_cursor(cursor))
    }))
}

fn stream_info(stream: &Stream) -> StreamInfo {
    StreamInfo {
        node_id: stream.pipe_wire_node_id(),
        position: position(stream.position()),
        logical_size: logical_size(stream.size()),
        source: stream.source_type().map(source_kind),
    }
}

async fn bounded<T>(
    step: &'static str,
    future: impl Future<Output = Result<T, ashpd::Error>>,
) -> Result<T, ScreencastError> {
    bounded_with(step, PORTAL_STEP_TIMEOUT, future).await
}

async fn bounded_with<T>(
    step: &'static str,
    timeout: Duration,
    future: impl Future<Output = Result<T, ashpd::Error>>,
) -> Result<T, ScreencastError> {
    let mut future = pin!(future);
    let mut timer = pin!(async_io::Timer::after(timeout));
    poll_fn(|context| {
        if let Poll::Ready(result) = future.as_mut().poll(context) {
            return Poll::Ready(result.map_err(portal_error));
        }
        timer
            .as_mut()
            .poll(context)
            .map(|_| Err(ScreencastError::Timeout(step)))
    })
    .await
}

fn should_retry_without_token(error: &ScreencastError) -> bool {
    !error.is_cancelled() && !matches!(error, ScreencastError::Timeout(_))
}

fn portal_error(error: ashpd::Error) -> ScreencastError {
    match error {
        ashpd::Error::Response(ResponseError::Cancelled)
        | ashpd::Error::Portal(PortalError::Cancelled(_)) => ScreencastError::Cancelled,
        ashpd::Error::PortalNotFound(interface) => {
            ScreencastError::PortalUnavailable(format!("no portal frontend implements {interface}"))
        }
        ashpd::Error::RequiresVersion(required, available) => ScreencastError::Unsupported(
            format!("version {required} of the interface (the desktop offers {available})"),
        ),
        ashpd::Error::Zbus(ref bus) | ashpd::Error::Portal(PortalError::ZBus(ref bus))
            if bus_unreachable(bus) =>
        {
            ScreencastError::PortalUnavailable(error.to_string())
        }
        error => ScreencastError::Portal(error.to_string()),
    }
}

fn bus_unreachable(error: &zbus::Error) -> bool {
    match error {
        zbus::Error::MethodError(name, _, _) => name.as_str() == SERVICE_UNKNOWN,
        zbus::Error::Address(_)
        | zbus::Error::InputOutput(_)
        | zbus::Error::Handshake(_)
        | zbus::Error::Connection(_, _) => true,
        _ => false,
    }
}

fn should_enrich_with_outputs(kind: SourceKind) -> bool {
    kind == SourceKind::Monitor
}

fn portal_source(kind: SourceKind) -> SourceType {
    match kind {
        SourceKind::Monitor => SourceType::MONITOR,
        SourceKind::Window => SourceType::WINDOW,
        SourceKind::Virtual => SourceType::VIRTUAL,
    }
}

fn source_kind(source: SourceType) -> SourceKind {
    match source {
        SourceType::MONITOR => SourceKind::Monitor,
        SourceType::WINDOW => SourceKind::Window,
        _ => SourceKind::Virtual,
    }
}

fn portal_cursor(cursor: CaptureCursor) -> CursorMode {
    match cursor {
        CaptureCursor::Hidden => CursorMode::HIDDEN,
        CaptureCursor::Metadata => CursorMode::METADATA,
        CaptureCursor::Embedded => CursorMode::EMBEDDED,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_a_dismissed_dialog_to_a_cancellation() {
        assert_eq!(
            portal_error(ashpd::Error::Response(ResponseError::Cancelled)),
            ScreencastError::Cancelled
        );
        assert_eq!(
            portal_error(ashpd::Error::Portal(PortalError::Cancelled(
                "closed".into()
            ))),
            ScreencastError::Cancelled
        );
    }

    #[test]
    fn maps_a_missing_portal_or_bus_to_unavailable() {
        let missing = portal_error(ashpd::Error::PortalNotFound(
            zbus::names::OwnedInterfaceName::try_from("org.freedesktop.portal.ScreenCast")
                .expect("interface name"),
        ));
        assert!(matches!(missing, ScreencastError::PortalUnavailable(_)));
        assert!(
            missing
                .to_string()
                .contains("org.freedesktop.portal.ScreenCast")
        );
    }

    #[test]
    fn does_not_retry_a_timed_out_user_selection() {
        assert!(!should_retry_without_token(&ScreencastError::Timeout(
            "waiting for the sharing selection"
        )));
        assert!(!should_retry_without_token(&ScreencastError::Cancelled));
        assert!(should_retry_without_token(&ScreencastError::Portal(
            "stale token".into()
        )));
        assert!(matches!(
            portal_error(ashpd::Error::Zbus(zbus::Error::Address("unset".into()))),
            ScreencastError::PortalUnavailable(_)
        ));
        assert!(matches!(
            portal_error(ashpd::Error::Portal(PortalError::ZBus(
                zbus::Error::Handshake("refused".into())
            ))),
            ScreencastError::PortalUnavailable(_)
        ));
    }

    #[test]
    fn maps_an_old_portal_to_unsupported() {
        assert_eq!(
            portal_error(ashpd::Error::RequiresVersion(4, 3)),
            ScreencastError::Unsupported(
                "version 4 of the interface (the desktop offers 3)".into()
            )
        );
    }

    #[test]
    fn keeps_other_portal_failures_descriptive() {
        assert!(matches!(
            portal_error(ashpd::Error::Response(ResponseError::Other)),
            ScreencastError::Portal(_)
        ));
        assert!(matches!(
            portal_error(ashpd::Error::NoResponse),
            ScreencastError::Portal(_)
        ));
        assert!(matches!(
            portal_error(ashpd::Error::Portal(PortalError::NotAllowed(
                "denied".into()
            ))),
            ScreencastError::Portal(_)
        ));
    }

    #[test]
    fn round_trips_source_kinds_through_portal_types() {
        for kind in [SourceKind::Monitor, SourceKind::Window, SourceKind::Virtual] {
            assert_eq!(source_kind(portal_source(kind)), kind);
        }
    }

    #[test]
    fn requests_the_matching_portal_cursor_mode() {
        assert_eq!(portal_cursor(CaptureCursor::Hidden), CursorMode::HIDDEN);
        assert_eq!(portal_cursor(CaptureCursor::Metadata), CursorMode::METADATA);
        assert_eq!(portal_cursor(CaptureCursor::Embedded), CursorMode::EMBEDDED);
    }

    #[test]
    fn times_out_a_portal_step_that_never_answers() {
        let outcome = async_io::block_on(bounded_with(
            "creating a session",
            Duration::ZERO,
            std::future::pending::<Result<(), ashpd::Error>>(),
        ));
        assert_eq!(outcome, Err(ScreencastError::Timeout("creating a session")));
    }

    #[test]
    fn passes_through_a_portal_answer_that_arrives_in_time() {
        let outcome = async_io::block_on(bounded_with(
            "listing source types",
            Duration::from_secs(30),
            std::future::ready(Ok::<_, ashpd::Error>(7)),
        ));
        assert_eq!(outcome, Ok(7));
    }

    #[test]
    fn enriches_only_monitor_streams_with_wayland_outputs() {
        assert!(should_enrich_with_outputs(SourceKind::Monitor));
        assert!(!should_enrich_with_outputs(SourceKind::Window));
        assert!(!should_enrich_with_outputs(SourceKind::Virtual));
    }
}
