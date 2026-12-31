//! Toasts, which Windows shows in the corner and keeps in its notification centre.

use std::{collections::VecDeque, hash::{Hash as _, Hasher as _}, sync::mpsc};

use windows::{
    Data::Xml::Dom::XmlDocument, Foundation::TypedEventHandler, UI::Notifications::{ToastNotification, ToastNotificationManager},
    Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegSetKeyValueW}, core::{HSTRING, Result},
};

use super::{Back, Notice, escaped};

pub type To = mpsc::Sender<Notice>;

/// Windows shows messages only for programs it knows by such a name. The setup takes it away again.
const ID: &str = "RustGate";

pub fn start(_: &tokio::runtime::Handle, back: Back) -> To {
    let (tx, rx) = mpsc::channel::<Notice>();
    std::thread::spawn(move || {
        let known = introduce();
        // A click is only heard while the message is kept.
        let mut kept = VecDeque::new();
        for n in rx {
            let r = known.clone().and_then(|()| show(&n, &back));
            back.end(r.map(|t| { kept.push_back(t); if kept.len() > 30 { kept.pop_front(); } }));
        }
    });
    tx
}

fn introduce() -> Result<()> {
    let key = HSTRING::from(format!(r"Software\Classes\AppUserModelId\{ID}"));
    let set = |name: &str, value: &str| {
        let v: Vec<u16> = value.encode_utf16().chain([0]).collect();
        // SAFETY: the pointer and the length describe `v`, which outlives the call.
        unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, &key, &HSTRING::from(name), REG_SZ.0, Some(v.as_ptr().cast()), (v.len() * 2) as u32) }.ok()
    };
    set("DisplayName", "RustGate")?;
    if let Some(dir) = std::env::var_os("LOCALAPPDATA").map(|d| std::path::PathBuf::from(d).join("RustGate")) {
        let icon = dir.join("icon.png");
        // Without the picture the message is still worth showing.
        if icon.exists() || std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&icon, include_bytes!("../../res/icon.png"))).is_ok() { set("IconUri", &icon.display().to_string())? }
    }
    Ok(())
}

fn show(n: &Notice, back: &Back) -> Result<ToastNotification> {
    let xml = XmlDocument::new()?;
    xml.LoadXml(&HSTRING::from(format!(r#"<toast><visual><binding template="ToastGeneric"><text>{}</text><text>{}</text></binding></visual></toast>"#, escaped(&n.title), escaped(&n.text))))?;
    let toast = ToastNotification::CreateToastNotification(&xml)?;
    // Tags are short, and keys can be long.
    let mut h = std::hash::DefaultHasher::new();
    n.key.hash(&mut h);
    toast.SetTag(&HSTRING::from(format!("{:016x}", h.finish())))?;
    let (back, tab) = (back.clone(), n.tab);
    toast.Activated(&TypedEventHandler::new(move |_, _| { back.click(tab); Ok(()) }))?;
    ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(ID))?.Show(&toast)?;
    Ok(toast)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Needs a desktop, so it is run on its own.
    #[test]
    #[ignore = "shows messages on the desktop"]
    fn windows_keeps_the_message() {
        let back = Back { wake: std::sync::Arc::new(|| {}), clicked: std::sync::Arc::default(), problem: std::sync::Arc::default() };
        introduce().unwrap();
        let notice = |title: &str| Notice { title: title.into(), text: "Claude Code on <web> & \"shop\"".into(), key: "one".into(), tab: 1 };
        let _kept = [show(&notice("First"), &back).unwrap(), show(&notice("Second"), &back).unwrap()];
        std::thread::sleep(std::time::Duration::from_secs(3));
        let all = ToastNotificationManager::History().unwrap().GetHistoryWithId(&HSTRING::from(ID)).unwrap();
        let texts: Vec<String> = all.into_iter().map(|t| t.Content().unwrap().GetElementsByTagName(&HSTRING::from("text")).unwrap().Item(0).unwrap().InnerText().unwrap().to_string_lossy()).collect();
        // The second one took the place of the first.
        assert_eq!(texts, ["Second"]);
    }
}
