//! API 11 state is owned by the running instance. No registry or polling thread.
use super::{key, Host, Plugin};
use crate::{app::App, popup::Kind};
use serde_json::{json, Value as V};
#[derive(Default, Debug, Clone)]
pub(super) struct Instance {
    watches: Vec<String>,
    services: Vec<Service>,
    pub(super) pending: Option<Notice>,
    shown: Option<Notice>,
}
#[derive(Debug, Clone)]
struct Service {
    name: String,
    version: u16,
    allow: Vec<String>,
}
#[derive(Debug, Clone, Default)]
pub(super) struct Notice {
    id: String,
    buttons: Vec<(String, String)>,
    sound: String,
}
fn permission(event: &str) -> Result<Option<&'static str>, &'static str> {
    Ok(match event {
        "system.lock" | "system.unlock" | "system.suspend" | "system.resume" | "fullscreen.changed"
        | "idle.changed" => None,
        "app.started" | "app.closed" => Some("window"),
        "dock.itemClicked" | "dock.itemHovered" => Some("layout"),
        "device.connected" | "device.disconnected" => Some("devices"),
        "clipboard.changed" => Some("clipboard"),
        "calendar.changed" => Some("calendar"),
        "drop" => Some("files"),
        "spectrum" => Some("spectrum"),
        "plugins.changed" => Some("bus"),
        _ => return Err("unknown event"),
    })
}
impl Service {
    fn visible_to(&self, caller: &str, name: &str, min: u64) -> bool {
        (name.is_empty() || self.name == name) && self.version as u64 >= min && self.allow.iter().any(|id| id == caller)
    }
}
impl Plugin {
    fn state(&mut self) -> &mut Instance {
        self.ext.platform.get_or_insert_default()
    }
    fn watches(&self, event: &str) -> bool {
        self.on
            && self
                .ext
                .platform
                .as_ref()
                .is_some_and(|s| s.watches.iter().any(|k| k == event))
            && permission(event).is_ok_and(|p| p.is_none_or(|p| self.may(p)))
    }
    pub fn services(&self) -> impl Iterator<Item = (&str, u16)> {
        self.ext
            .platform
            .iter()
            .flat_map(|s| &s.services)
            .map(|s| (s.name.as_str(), s.version))
    }
}
impl Host {
    pub fn watching(&self, name: &str) -> bool {
        self.list.iter().any(|p| p.watches(name))
    }
    pub fn signal(&mut self, name: &str, data: &str) {
        for p in &self.list {
            if p.watches(name) {
                self.live.event(&p.id, name, data)
            }
        }
    }
    pub fn accepts_files(&self, id: &str) -> bool {
        self.list.iter().any(|p| p.id == id && p.watches("drop"))
    }
    pub fn file_drop(&mut self, id: &str, target: &str, files: &[String]) -> bool {
        if !self.list.iter().any(|p| p.id == id && p.watches("drop")) || !self.live.has(id) {
            return false;
        }
        let files: Vec<_> = files.iter().filter(|f| f.len() < 4096).take(16).collect();
        if files.is_empty() {
            return false;
        }
        self.live
            .event(id, "drop", &json!({"target":target,"files":files}).to_string());
        true
    }
    pub fn apps_changed(&mut self, before: &[crate::tasks::Win], after: &[crate::tasks::Win]) {
        for (name, old, new) in [("app.started", before, after), ("app.closed", after, before)] {
            if !self.watching(name) {
                continue;
            }
            let mut known: std::collections::HashSet<_> = old.iter().map(|w| &w.key).collect();
            for w in new.iter().filter(|w| known.insert(&w.key)).take(32) {
                self.signal(name, &json!({"exe":w.exe,"id":crate::dock::tag_of(&w.key)}).to_string());
            }
        }
    }
    pub fn sound_policy(&mut self, quiet: bool) {
        if std::mem::replace(&mut self.quiet, quiet) == quiet {
            return;
        }
        for p in &self.list {
            if p.on && p.may("sound") {
                self.live.event(
                    &p.id,
                    "soundPolicy",
                    if quiet || p.ext.muted { "true" } else { "false" },
                );
            }
        }
    }
    fn available<'a>(
        &'a self,
        caller: &'a str,
        name: &'a str,
        min: u64,
    ) -> impl Iterator<Item = (&'a str, &'a Service)> {
        self.list
            .iter()
            .filter(move |p| p.on && p.id != caller && p.may("bus") && self.live.has(&p.id))
            .flat_map(|p| {
                p.ext
                    .platform
                    .iter()
                    .flat_map(|s| &s.services)
                    .map(move |s| (p.id.as_str(), s))
            })
            .filter(move |(_, s)| s.visible_to(caller, name, min))
    }
    pub(super) fn offers(&self, id: &str, caller: &str, name: &str, version: u64) -> bool {
        self.available(caller, name, version)
            .any(|(to, s)| to == id && s.version as u64 == version)
    }
    pub fn notice_buttons(&self, id: &str) -> &[(String, String)] {
        self.list
            .iter()
            .find(|p| p.on && p.id == id)
            .and_then(|p| p.ext.platform.as_ref()?.shown.as_ref())
            .map_or(&[], |n| n.buttons.as_slice())
    }
    pub fn showing_notice(&mut self, id: &str) -> bool {
        let Some(s) = self
            .list
            .iter_mut()
            .find(|p| p.on && p.id == id)
            .and_then(|p| p.ext.platform.as_mut())
        else {
            return false;
        };
        s.shown = s.pending.take();
        let Some(note) = &s.shown else { return false };
        if !note.sound.is_empty() {
            self.live
                .event(id, "@notifySound", &json!({"file":note.sound}).to_string());
        }
        !note.buttons.is_empty()
    }
}
impl App {
    pub(super) fn platform_request(&mut self, id: &str, req: &V) -> Result<V, &'static str> {
        let p = self
            .plugins
            .list
            .iter_mut()
            .find(|p| p.id == id && p.on)
            .ok_or("inactive")?;
        let a = &req["arg"];
        let name = a["name"].as_str().unwrap_or_default();
        match req["method"].as_str().unwrap_or_default() {
            "watch" => {
                if permission(name)?.is_some_and(|perm| !p.may(perm)) {
                    return Err("permission denied");
                }
                let state = p.state();
                state.watches.retain(|s| s != name);
                if a["enabled"] == true {
                    state.watches.push(name.into());
                }
                if name == "clipboard.changed" {
                    self.sync_clip_watch();
                }
                if name == "spectrum" {
                    if a["enabled"] == true && self.plugins.meter.is_some() {
                        self.plugins.meter = Some([u16::MAX; 5]);
                    }
                    self.anim();
                }
                if matches!(name, "system.lock" | "system.unlock") {
                    self.session_watch();
                }
            }
            "calendar" if p.may("calendar") => {
                let from = a["from"].as_i64().ok_or("from")?.div_euclid(1000);
                let to = a["to"].as_i64().ok_or("to")?.div_euclid(1000);
                if to <= from || to - from > 366 * 86400 {
                    return Err("calendar range");
                }
                return Ok(V::Array(crate::caldav::events().iter().filter(|e|e.end>from&&e.start<to).take(128).map(|e|json!({
                    "title":e.title.chars().take(160).collect::<String>(),"calendar":e.calendar.chars().take(80).collect::<String>(),
                    "start":e.start.saturating_mul(1000),"end":e.end.saturating_mul(1000),"allDay":e.all_day
                })).collect()));
            }
            "discover" if p.may("bus") => {
                return Ok(V::Array(
                    self.plugins
                        .available(id, name, a["minVersion"].as_u64().unwrap_or(1))
                        .take(128)
                        .map(|(id, s)| json!({"id":id,"name":s.name,"version":s.version}))
                        .collect(),
                ))
            }
            "service" if p.may("bus") && key(name) => {
                let list = &mut p.state().services;
                if a["remove"] == true {
                    list.retain(|s| s.name != name);
                } else {
                    let version = a["version"]
                        .as_u64()
                        .filter(|v| (1..=65535).contains(v))
                        .ok_or("invalid version")? as u16;
                    let ids = a["allow"].as_array().filter(|a| a.len() <= 32).ok_or("allow list")?;
                    let allow = ids
                        .iter()
                        .map(|i| {
                            i.as_str()
                                .filter(|s| !s.is_empty() && s.len() <= 128)
                                .map(str::to_string)
                                .ok_or("invalid caller")
                        })
                        .collect::<Result<_, _>>()?;
                    list.retain(|s| s.name != name);
                    if list.len() >= 32 {
                        return Err("service limit");
                    }
                    list.push(Service {
                        name: name.into(),
                        version,
                        allow,
                    });
                }
                self.plugins.signal("plugins.changed", "{}");
            }
            "notice" => return self.plugin_notice(id, a).map(V::Bool),
            _ => return Err("permission denied"),
        }
        Ok(V::Bool(true))
    }
    fn plugin_notice(&mut self, id: &str, a: &V) -> Result<bool, &'static str> {
        let p = self
            .plugins
            .list
            .iter_mut()
            .find(|p| p.id == id && p.on)
            .ok_or("inactive")?;
        let text = |k: &str, n| a[k].as_str().unwrap_or_default().chars().take(n).collect::<String>();
        let tag = text("id", 48);
        if !tag.is_empty() && !key(&tag) {
            return Err("invalid notice id");
        }
        let current = matches!(self.toast.as_ref().map(|t|&t.kind),Some(Kind::Toast(n)) if n.plug()==Some(id))
            && p.state().shown.as_ref().is_some_and(|s| s.id == tag);
        let queued =
            p.state().pending.as_ref().is_some_and(|s| s.id == tag) && self.plugins.says.iter().any(|n| n.aumid == id);
        if a["dismiss"] == true {
            if queued {
                self.plugins.says.retain(|n| n.aumid != id);
                p.state().pending = None;
            }
            if current {
                self.toast = None;
                self.untimer(crate::app::T_TOAST);
                self.next_toast();
            }
            return Ok(current || queued);
        }
        let sound = text("sound", 120);
        if !sound.is_empty() && (!p.may("sound") || !crate::jshost::plain(&sound)) {
            return Err("sound permission or name");
        }
        let buttons = a["actions"]
            .as_array()
            .into_iter()
            .flatten()
            .take(3)
            .filter_map(|v| {
                let act = v["act"].as_str()?;
                let label = v["text"].as_str()?;
                (key(act) && !label.is_empty()).then(|| (label.chars().take(20).collect(), act.into()))
            })
            .collect();
        let spec = Notice {
            id: tag,
            buttons,
            sound,
        };
        let title = text("title", 80);
        if title.is_empty() {
            return Err("title required");
        }
        if a["update"] == true {
            if current {
                p.state().shown = Some(spec);
                if let Some(Kind::Toast(n)) = self.toast.as_mut().map(|p| &mut p.kind) {
                    n.title = title;
                    n.body = text("sub", 200);
                }
                self.draw_toast();
            } else if queued {
                p.state().pending = Some(spec);
                if let Some(n) = self.plugins.says.iter_mut().find(|n| n.aumid == id) {
                    n.title = title;
                    n.body = text("sub", 200);
                }
            }
            return Ok(current || queued);
        }
        let Some(n) = p.note(
            title,
            text("sub", 200),
            super::hex(&text("icon", 16)).unwrap_or_default(),
        ) else {
            return Ok(false);
        };
        p.state().pending = Some(spec);
        self.plugins.says.retain(|n| n.aumid != id);
        self.plugins.says.push(n);
        self.next_toast();
        Ok(true)
    }
    pub(crate) fn session_watch(&self) {
        use windows::Win32::System::RemoteDesktop::*;
        thread_local! {static ACTIVE:std::cell::Cell<bool>=const{std::cell::Cell::new(false)};}
        let want = self.plugins.watching("system.lock") || self.plugins.watching("system.unlock");
        if ACTIVE.replace(want) != want {
            unsafe {
                let _ = if want {
                    WTSRegisterSessionNotification(self.ctl, 0)
                } else {
                    WTSUnRegisterSessionNotification(self.ctl)
                };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api11_service_requires_exact_caller_and_compatible_version() {
        let service = Service {
            name: "status".into(),
            version: 2,
            allow: vec!["reader~a".into()],
        };
        assert!(service.visible_to("reader~a", "", 1));
        assert!(service.visible_to("reader~a", "status", 2));
        assert!(!service.visible_to("reader~a", "status", 3));
        assert!(!service.visible_to("reader~a", "control", 1));
        assert!(!service.visible_to("reader", "status", 1));
        assert!(!service.visible_to("reader~b", "status", 1));
    }

    #[test]
    fn api11_revocation_and_unload_release_subscriptions() {
        let mut p = super::super::test_plugin("editor", "api=11\njs=main.js\npermissions=files,clipboard");
        for event in ["drop", "clipboard.changed", "spectrum", "system.resume", "unrecognized"] {
            p.state().watches.push(event.into());
        }
        assert!(p.watches("drop") && p.watches("clipboard.changed"));
        assert!(!p.watches("spectrum") && !p.watches("unrecognized"));
        p.perms.clear();
        assert!(!p.watches("drop") && !p.watches("clipboard.changed"));
        assert!(p.watches("system.resume"));
        p.ext.clear_live();
        assert!(!p.watches("system.resume"));
    }
}
