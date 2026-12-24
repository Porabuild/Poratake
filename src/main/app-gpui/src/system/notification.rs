#[cfg(target_os = "macos")]
use block2::{DynBlock, RcBlock};
#[cfg(target_os = "macos")]
use objc2::rc::Retained;
#[cfg(target_os = "macos")]
use objc2::runtime::{Bool, ProtocolObject};
#[cfg(target_os = "macos")]
use objc2::{define_class, msg_send, AnyThread};
#[cfg(target_os = "macos")]
use objc2_foundation::{NSBundle, NSError, NSObject, NSObjectProtocol, NSString};
#[cfg(target_os = "macos")]
use objc2_user_notifications::{
    UNAuthorizationOptions, UNMutableNotificationContent, UNNotification,
    UNNotificationPresentationOptions, UNNotificationRequest, UNUserNotificationCenter,
    UNUserNotificationCenterDelegate,
};
#[cfg(windows)]
use windows::core::HSTRING;
#[cfg(windows)]
use windows::Data::Xml::Dom::XmlDocument;
#[cfg(windows)]
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};

#[cfg(windows)]
const APP_USER_MODEL_ID: &str = "electron.app.Poratake";

#[cfg(test)]
thread_local! {
    static TEST_NOTIFICATIONS: std::cell::RefCell<std::rc::Weak<std::cell::RefCell<Vec<String>>>> = std::cell::RefCell::default();
}

#[cfg(test)]
pub(crate) fn capture_for_test() -> std::rc::Rc<std::cell::RefCell<Vec<String>>> {
    let notifications = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    TEST_NOTIFICATIONS.with_borrow_mut(|capture| *capture = std::rc::Rc::downgrade(&notifications));
    notifications
}

pub fn show(title: &str, body: &str) {
    #[cfg(test)]
    if let Some(notifications) = TEST_NOTIFICATIONS.with_borrow(|capture| capture.upgrade()) {
        notifications.borrow_mut().push(title.to_string());
        return;
    }
    #[cfg(feature = "parity")]
    if crate::ui::parity::record_notification(title, body, false) {
        return;
    }
    #[cfg(windows)]
    if let Err(error) = show_toast(title, body, None) {
        eprintln!("[notification] failed to show the toast: {error}");
    }
    #[cfg(target_os = "macos")]
    show_macos_notification(title, body);
    #[cfg(target_os = "linux")]
    {
        let title = title.to_owned();
        let body = body.to_owned();
        std::thread::spawn(move || {
            if let Err(error) = show_linux_notification(&title, &body, false) {
                eprintln!("[notification] failed to show notification: {error}");
            }
        });
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    let _ = (title, body);
}

const TRANSIENT_DURATION: std::time::Duration = std::time::Duration::from_secs(5);

/// `showTransientNotification`: silent like `show`, dismissed after 5s. The
/// dismissal runs on the main thread — on Windows the history call needs the
/// COM apartment `show_toast` already runs in.
pub fn show_transient(cx: &mut gpui::App, title: &str, body: &str) {
    #[cfg(test)]
    if let Some(notifications) = TEST_NOTIFICATIONS.with_borrow(|capture| capture.upgrade()) {
        notifications.borrow_mut().push(title.to_string());
        return;
    }
    #[cfg(feature = "parity")]
    if crate::ui::parity::record_notification(title, body, true) {
        return;
    }
    #[cfg(windows)]
    {
        let tag = format!(
            "poratake-transient-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        );
        match show_toast(title, body, Some(&tag)) {
            Ok(()) => {
                cx.spawn(async move |cx| dismiss_transient(cx, tag).await)
                    .detach();
            }
            Err(error) => eprintln!("[notification] failed to show the toast: {error}"),
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(identifier) = show_macos_notification(title, body) {
            cx.spawn(async move |cx| dismiss_transient(cx, identifier).await)
                .detach();
        }
    }
    #[cfg(target_os = "linux")]
    {
        let _ = cx;
        let title = title.to_owned();
        let body = body.to_owned();
        std::thread::spawn(move || {
            if let Err(error) = show_linux_notification(&title, &body, true) {
                eprintln!("[notification] failed to show notification: {error}");
            }
        });
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    let _ = (cx, title, body);
}

#[cfg(windows)]
async fn dismiss_transient(cx: &mut gpui::AsyncApp, tag: String) {
    cx.background_executor().timer(TRANSIENT_DURATION).await;
    cx.update(|_| {
        if let Err(error) = remove_toast(&tag) {
            eprintln!("[notification] failed to dismiss the toast: {error}");
        }
    });
}

#[cfg(target_os = "macos")]
async fn dismiss_transient(cx: &mut gpui::AsyncApp, identifier: String) {
    cx.background_executor().timer(TRANSIENT_DURATION).await;
    cx.update(|_| remove_macos_notification(&identifier));
}

#[cfg(target_os = "linux")]
fn show_linux_notification(title: &str, body: &str, transient: bool) -> Result<(), dbus::Error> {
    use std::collections::HashMap;
    use std::time::Duration;

    use dbus::arg::{RefArg, Variant};
    use dbus::blocking::Connection;

    let connection = Connection::new_session()?;
    let proxy = connection.with_proxy(
        "org.freedesktop.Notifications",
        "/org/freedesktop/Notifications",
        Duration::from_secs(2),
    );
    let _: (u32,) = proxy.method_call(
        "org.freedesktop.Notifications",
        "Notify",
        (
            "Poratake",
            0_u32,
            "",
            title,
            body,
            Vec::<String>::new(),
            HashMap::<String, Variant<Box<dyn RefArg>>>::new(),
            if transient {
                TRANSIENT_DURATION.as_millis() as i32
            } else {
                -1_i32
            },
        ),
    )?;
    Ok(())
}

#[cfg(target_os = "macos")]
define_class!(
    #[unsafe(super(NSObject))]
    #[name = "PoratakeNotificationDelegate"]
    struct ForegroundNotificationDelegate;

    unsafe impl NSObjectProtocol for ForegroundNotificationDelegate {}

    unsafe impl UNUserNotificationCenterDelegate for ForegroundNotificationDelegate {
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present_notification(
            &self,
            _center: &UNUserNotificationCenter,
            _notification: &UNNotification,
            completion_handler: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            completion_handler
                .call((UNNotificationPresentationOptions::Banner
                    | UNNotificationPresentationOptions::List,));
        }
    }
);

#[cfg(target_os = "macos")]
impl ForegroundNotificationDelegate {
    fn new() -> Retained<Self> {
        let this = Self::alloc().set_ivars(());
        unsafe { msg_send![super(this), init] }
    }
}

#[cfg(target_os = "macos")]
struct SendableDelegate(Retained<ForegroundNotificationDelegate>);

#[cfg(target_os = "macos")]
unsafe impl Send for SendableDelegate {}
#[cfg(target_os = "macos")]
unsafe impl Sync for SendableDelegate {}

#[cfg(target_os = "macos")]
fn ensure_macos_notification_delegate(center: &UNUserNotificationCenter) {
    static DELEGATE: std::sync::OnceLock<SendableDelegate> = std::sync::OnceLock::new();
    let delegate = DELEGATE.get_or_init(|| {
        let delegate = ForegroundNotificationDelegate::new();
        center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        SendableDelegate(delegate)
    });
    let _ = &delegate.0;
}

#[cfg(target_os = "macos")]
fn show_macos_notification(title: &str, body: &str) -> Option<String> {
    // `currentNotificationCenter` throws an Objective-C exception when the
    // process has no bundle identifier (a bare binary, as in `cargo test`),
    // and Rust cannot catch Objective-C exceptions — the process aborts.
    NSBundle::mainBundle().bundleIdentifier()?;
    let identifier = format!(
        "poratake-{}",
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
    );
    let center = UNUserNotificationCenter::currentNotificationCenter();
    ensure_macos_notification_delegate(&center);
    let title = title.to_owned();
    let body = body.to_owned();
    let center_for_authorization = center.clone();
    let identifier_for_request = identifier.clone();
    let authorization = RcBlock::new(move |granted: Bool, error: *mut NSError| {
        if !error.is_null() {
            eprintln!("[notification] failed to request notification authorization");
            return;
        }
        if !granted.as_bool() {
            return;
        }

        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(&title));
        content.setBody(&NSString::from_str(&body));
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
            &NSString::from_str(&identifier_for_request),
            &content,
            None,
        );
        let completion = RcBlock::new(|error: *mut NSError| {
            if !error.is_null() {
                eprintln!("[notification] failed to show notification");
            }
        });
        center_for_authorization
            .addNotificationRequest_withCompletionHandler(&request, Some(&completion));
    });
    center.requestAuthorizationWithOptions_completionHandler(
        UNAuthorizationOptions::Alert,
        &authorization,
    );
    Some(identifier)
}

#[cfg(target_os = "macos")]
fn remove_macos_notification(identifier: &str) {
    use objc2_foundation::NSArray;

    if NSBundle::mainBundle().bundleIdentifier().is_none() {
        return;
    }
    let center = UNUserNotificationCenter::currentNotificationCenter();
    let identifier = NSString::from_str(identifier);
    let identifiers = NSArray::from_slice(&[&*identifier]);
    center.removeDeliveredNotificationsWithIdentifiers(&identifiers);
}

#[cfg(windows)]
fn show_toast(title: &str, body: &str, tag: Option<&str>) -> windows::core::Result<()> {
    let document = XmlDocument::new()?;
    document.LoadXml(&HSTRING::from(toast_xml(title, body)))?;
    let notification = ToastNotification::CreateToastNotification(&document)?;
    if let Some(tag) = tag {
        notification.SetTag(&HSTRING::from(tag))?;
    }
    // No `SetExpirationTime` here, deliberately. An expiry only seconds out
    // makes Windows drop the toast outright: `Show` still returns `Ok` and
    // nothing is delivered, which is close to impossible to notice. Verified by
    // watching `wpndatabase.db-wal` -- with the expiry set the file never moved,
    // without it the toast landed every time.
    //
    // Electron does not set an OS expiry either. `showNotification` sets none,
    // and `showTransientNotification` closes the toast from a JS `setTimeout`,
    // which is a different mechanism. `show_transient` mirrors it by removing
    // the toast's tag from the notification history after 5s; `Toast::show`
    // mirrors `showNotification`: Windows dismisses the banner on its own and
    // the entry stays in the Action Center, exactly as Electron's does.
    let notifier =
        ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_USER_MODEL_ID))?;
    notifier.Show(&notification)
}

#[cfg(windows)]
fn remove_toast(tag: &str) -> windows::core::Result<()> {
    ToastNotificationManager::History()?.Remove(&HSTRING::from(tag))
}

#[cfg(windows)]
fn toast_xml(title: &str, body: &str) -> String {
    format!(
        r#"<toast><visual><binding template="ToastGeneric"><text>{}</text><text>{}</text></binding></visual><audio silent="true"/></toast>"#,
        escape(title),
        escape(body)
    )
}

/// XML-escapes a toast payload. Titles and bodies carry file names and error
/// strings; a bare `&` or `<` makes `LoadXml` fail and the notification
/// silently vanish.
#[cfg(any(windows, test))]
fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            _ => escaped.push(character),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    #[cfg(windows)]
    use windows::core::HSTRING;
    #[cfg(windows)]
    use windows::Data::Xml::Dom::XmlDocument;

    use super::escape;
    #[cfg(windows)]
    use super::toast_xml;

    #[cfg(target_os = "macos")]
    #[test]
    fn show_does_not_abort_without_a_bundle_identifier() {
        super::show("title", "body");
    }

    #[test]
    fn escape_handles_the_xml_metacharacters() {
        assert_eq!(escape("A & B"), "A &amp; B");
        assert_eq!(escape("<tag>"), "&lt;tag&gt;");
        assert_eq!(
            escape("C:\\tmp\\a & b < final>.png"),
            "C:\\tmp\\a &amp; b &lt; final&gt;.png"
        );
        assert_eq!(escape("say \"hi\""), "say &quot;hi&quot;");
        assert_eq!(escape("plain text"), "plain text");
    }

    #[cfg(windows)]
    #[test]
    fn a_title_and_body_with_ampersands_and_angle_brackets_load_as_xml() {
        let xml = toast_xml("A & B", "<error> failed to write &/read");
        let document = XmlDocument::new().expect("create an XmlDocument");
        assert!(
            document.LoadXml(&HSTRING::from(xml)).is_ok(),
            "unescaped metacharacters would make LoadXml fail"
        );
    }
}
