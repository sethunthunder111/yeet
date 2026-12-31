//! Real Windows notifications for what arrives on the phone.

pub struct Toast<'a> {
    pub key: &'a str,
    pub app: &'a str,
    pub title: &'a str,
    pub text: &'a str,
    pub icon: Option<&'a std::path::Path>,
    pub reply: bool,
    pub code: Option<&'a str>,
}

pub enum Press {
    Open,
    Reply(String),
    Copy(String),
}

#[cfg(windows)]
pub use win::{call, clear, register, show, show_plain};

#[cfg(windows)]
mod win {
    use super::*;
    use std::{collections::HashMap, sync::Mutex};
    use windows::{
        core::{Interface, HSTRING},
        Data::Xml::Dom::XmlDocument,
        Foundation::{IPropertyValue, TypedEventHandler},
        UI::Notifications::{ToastActivatedEventArgs, ToastNotification, ToastNotificationManager},
    };

    const AUMID: &str = "app.carry.sync";

    /// Toasts on screen. Windows only reports presses for ones we still hold.
    static LIVE: Mutex<Option<HashMap<String, ToastNotification>>> = Mutex::new(None);

    /// Windows shows this name and icon on every notification.
    pub fn register(name: &str, icon: &std::path::Path) {
        use winreg::{enums::HKEY_CURRENT_USER, RegKey};
        if let Ok((k, _)) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(format!(r"Software\Classes\AppUserModelId\{AUMID}")) {
            let _ = k.set_value("DisplayName", &name);
            let _ = k.set_value("IconUri", &icon.to_string_lossy().as_ref());
        }
        unsafe {
            let _ = windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(&HSTRING::from(AUMID));
        }
    }

    fn esc(s: &str) -> String {
        s.chars()
            .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
            .take(600)
            .flat_map(|c| match c {
                '&' => "&amp;".chars().collect::<Vec<_>>(),
                '<' => "&lt;".chars().collect(),
                '>' => "&gt;".chars().collect(),
                '"' => "&quot;".chars().collect(),
                '\'' => "&apos;".chars().collect(),
                c => vec![c],
            })
            .collect()
    }

    fn tag(key: &str) -> HSTRING {
        HSTRING::from(&blake3::hash(key.as_bytes()).to_hex()[..16])
    }

    pub fn show(t: &Toast, on: impl Fn(Press) + Send + 'static) -> windows::core::Result<()> {
        let icon = t.icon.map(|p| format!(r#"<image placement="appLogoOverride" src="{}"/>"#, esc(&p.to_string_lossy()))).unwrap_or_default();
        let mut actions = String::new();
        if t.reply {
            actions += r#"<input id="r" type="text" placeHolderContent="Reply"/><action content="Send" arguments="reply" hint-inputId="r"/>"#;
        }
        if let Some(c) = t.code {
            actions += &format!(r#"<action content="Copy {0}" arguments="copy:{0}"/>"#, esc(c));
        }
        let xml = format!(
            r#"<toast launch="open"><visual><binding template="ToastGeneric"><text>{}</text><text>{}</text>{icon}<text placement="attribution">{}</text></binding></visual><actions>{actions}</actions><audio silent="true"/></toast>"#,
            esc(if t.title.is_empty() { t.app } else { t.title }), esc(t.text), esc(t.app)
        );
        let doc = XmlDocument::new()?;
        doc.LoadXml(&HSTRING::from(xml))?;
        let n = ToastNotification::CreateToastNotification(&doc)?;
        n.SetTag(&tag(t.key))?;
        n.SetGroup(&HSTRING::from("phone"))?;
        n.Activated(&TypedEventHandler::new(move |_, a: windows::core::Ref<windows::core::IInspectable>| {
            let Some(a) = a.as_ref().and_then(|a| a.cast::<ToastActivatedEventArgs>().ok()) else { return Ok(()) };
            let arg = a.Arguments()?.to_string();
            if arg == "reply" {
                let v = a.UserInput()?.Lookup(&HSTRING::from("r"))?.cast::<IPropertyValue>()?.GetString()?.to_string();
                if !v.trim().is_empty() {
                    on(Press::Reply(v));
                }
            } else if let Some(c) = arg.strip_prefix("copy:") {
                on(Press::Copy(c.into()));
            } else {
                on(Press::Open);
            }
            Ok(())
        }))?;
        ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(AUMID))?.Show(&n)?;
        let mut l = LIVE.lock().unwrap();
        let m = l.get_or_insert_with(HashMap::new);
        if m.len() > 100 {
            m.clear();
        }
        m.insert(t.key.into(), n);
        Ok(())
    }

    /// Rings and stays until it's answered here, there, or over. `on`: "answer", "end", or none for a click on it.
    pub fn call(key: &str, who: &str, what: &str, app: &str, answer: bool, end: bool, on: impl Fn(Option<&'static str>) + Send + 'static) -> windows::core::Result<()> {
        let mut b = String::new();
        if answer {
            b += r#"<action content="Answer" arguments="answer" hint-buttonStyle="Success"/>"#;
        }
        if end {
            b += r#"<action content="Decline" arguments="end" hint-buttonStyle="Critical"/>"#;
        }
        if b.is_empty() {
            b += r#"<action content="Dismiss" arguments="dismiss" activationType="system"/>"#;
        }
        let xml = format!(
            r#"<toast launch="open" scenario="incomingCall" useButtonStyle="true"><visual><binding template="ToastGeneric"><text>{}</text><text>{}</text><text placement="attribution">{}</text></binding></visual><actions>{b}</actions><audio src="ms-winsoundevent:Notification.Looping.Call" loop="true"/></toast>"#,
            esc(who), esc(what), esc(app)
        );
        let doc = XmlDocument::new()?;
        doc.LoadXml(&HSTRING::from(xml))?;
        let n = ToastNotification::CreateToastNotification(&doc)?;
        n.SetTag(&tag(key))?;
        n.SetGroup(&HSTRING::from("phone"))?;
        n.Activated(&TypedEventHandler::new(move |_, a: windows::core::Ref<windows::core::IInspectable>| {
            let arg = a.as_ref().and_then(|a| a.cast::<ToastActivatedEventArgs>().ok()).and_then(|a| a.Arguments().ok()).map(|a| a.to_string()).unwrap_or_default();
            on(match arg.as_str() { "answer" => Some("answer"), "end" => Some("end"), _ => None });
            Ok(())
        }))?;
        ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(AUMID))?.Show(&n)?;
        LIVE.lock().unwrap().get_or_insert_with(HashMap::new).insert(key.into(), n);
        Ok(())
    }

    pub fn show_plain(title: &str, text: &str, on: impl Fn() + Send + 'static) {
        let t = Toast { key: "yeet", app: "Yeet", title, text, icon: None, reply: false, code: None };
        let _ = show(&t, move |_| on());
    }

    /// Read or dismissed on the phone: take it off the laptop too.
    pub fn clear(key: &str) {
        if let Some(m) = LIVE.lock().unwrap().as_mut() {
            m.remove(key);
        }
        if let Ok(h) = ToastNotificationManager::History() {
            let _ = h.RemoveGroupedTagWithId(&tag(key), &HSTRING::from("phone"), &HSTRING::from(AUMID));
        }
    }
}

#[cfg(not(windows))]
pub fn register(_: &str, _: &std::path::Path) {}
#[cfg(not(windows))]
pub fn show(t: &Toast, _: impl Fn(Press) + Send + 'static) -> Result<(), std::convert::Infallible> {
    let _ = (t.key, t.app, t.title, t.text, t.icon, t.reply, t.code, Press::Open, Press::Reply(String::new()), Press::Copy(String::new()));
    Ok(())
}
#[cfg(not(windows))]
pub fn show_plain(_: &str, _: &str, _: impl Fn() + Send + 'static) {}
#[cfg(not(windows))]
pub fn clear(_: &str) {}
#[cfg(not(windows))]
pub fn call(_: &str, _: &str, _: &str, _: &str, _: bool, _: bool, _: impl Fn(Option<&'static str>) + Send + 'static) -> Result<(), std::convert::Infallible> {
    Ok(())
}
