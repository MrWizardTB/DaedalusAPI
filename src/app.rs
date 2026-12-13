//! Daedalus API's window: collections and history on the left, the
//! request editor in the middle, the response below; environments and
//! curl import in dialogs.

use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{SystemTime, UNIX_EPOCH};

use daedalus_core::edition::Dirs;
use daedalus_core::updates::AutoUpdate;
use daedalus_ui::icons::{self, Icon};
use daedalus_ui::widgets::UpdateAction;
use daedalus_ui::{theme, widgets};
use egui::{Color32, Key, KeyboardShortcut, Modifiers, RichText, ScrollArea, TextEdit, Ui, vec2};

use crate::model::{
    Auth, BodyKind, Collection, Environment, KeyValue, Method, Request, Response, export_curl,
    import_curl, pretty_json,
};
use crate::send;
use crate::store::{Environments, History, HistoryEntry, Store};

const DIR_NAME: &str = "daedalus-api";
const SEND: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Enter);
const SAVE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::S);

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReqTab {
    Params,
    Headers,
    Body,
    Auth,
    Options,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RespTab {
    Body,
    Headers,
    Raw,
}

enum Dialog {
    Import(String),
    Environments { selected: usize },
    NewCollection(String),
    Rename(String),
}

/// What a click in the sidebar asks for; applied after drawing.
enum SideAction {
    Open(usize, usize),
    NewRequest(usize),
    DeleteRequest(usize, usize),
    DeleteCollection(usize),
    FromHistory(usize),
    ClearHistory,
}

type Sent = (u64, Result<Response, String>);

pub struct ApiApp {
    /// Automatic updates (daily check at startup, install on click).
    updates: Option<AutoUpdate>,
    store: Option<Store>,
    collections: Vec<Collection>,
    envs: Environments,
    history: History,
    current: Request,
    /// Collection and index the request was opened from.
    origin: Option<(usize, usize)>,
    /// The request as last saved, to show unsaved edits.
    saved: Option<Request>,
    req_tab: ReqTab,
    resp_tab: RespTab,
    response: Option<Result<Response, String>>,
    pretty: Option<String>,
    /// Id of the send in flight.
    sending: Option<u64>,
    next_id: u64,
    tx: Sender<Sent>,
    rx: Receiver<Sent>,
    dialog: Option<Dialog>,
    message: Option<(String, bool)>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// `1536` → `1.5 KB`.
pub fn human_size(n: u64) -> String {
    match n {
        0..1024 => format!("{n} B"),
        1024..1_048_576 => format!("{:.1} KB", n as f64 / 1024.0),
        _ => format!("{:.1} MB", n as f64 / 1_048_576.0),
    }
}

fn status_color(code: u16) -> Color32 {
    match code {
        200..300 => theme::success(),
        300..400 => theme::info(),
        400..500 => theme::warning(),
        _ => theme::error(),
    }
}

fn method_color(m: Method) -> Color32 {
    match m {
        Method::Get => theme::success(),
        Method::Post => theme::warning(),
        Method::Put | Method::Patch => theme::info(),
        Method::Delete => theme::error(),
        Method::Head | Method::Options => theme::text_secondary(),
    }
}

impl ApiApp {
    pub fn new(ctx: &egui::Context) -> Self {
        theme::install(ctx);
        let dirs = Dirs::resolve(DIR_NAME, &|k| std::env::var_os(k));
        let updates = dirs.as_ref().map(|d| {
            let repaint = ctx.clone();
            AutoUpdate::for_app("api", env!("CARGO_PKG_VERSION"), d, move || {
                repaint.request_repaint()
            })
        });
        let store = dirs.map(|d| Store::new(d.data));
        let (tx, rx) = channel();
        let mut app = Self {
            updates,
            store,
            collections: Vec::new(),
            envs: Environments::default(),
            history: History::default(),
            current: Request::default(),
            origin: None,
            saved: None,
            req_tab: ReqTab::Params,
            resp_tab: RespTab::Body,
            response: None,
            pretty: None,
            sending: None,
            next_id: 0,
            tx,
            rx,
            dialog: None,
            message: None,
        };
        match &app.store {
            Some(s) => {
                let (c, errors) = s.load_collections();
                app.collections = c;
                app.envs = s.load_environments();
                app.history = s.load_history();
                if !errors.is_empty() {
                    app.message = Some((format!("Not loaded: {}", errors.join("; ")), true));
                }
            }
            None => {
                app.message = Some((
                    "No home folder: collections and history are not saved".into(),
                    true,
                ))
            }
        }
        app
    }

    fn say(&mut self, m: impl Into<String>, err: bool) {
        self.message = Some((m.into(), err));
    }

    fn vars(&self) -> Vec<(String, String)> {
        self.envs
            .active()
            .map(|e| e.resolved(&|k| std::env::var(k).ok()))
            .unwrap_or_default()
    }

    fn send(&mut self, ctx: &egui::Context) {
        if self.sending.is_some() {
            return;
        }
        match self.current.prepare(&self.vars()) {
            Ok(p) => {
                self.next_id += 1;
                self.sending = Some(self.next_id);
                self.message = None;
                send::spawn(self.next_id, p, self.tx.clone(), ctx.clone());
            }
            Err(e) => self.say(e, true),
        }
    }

    fn receive(&mut self) {
        while let Ok((id, r)) = self.rx.try_recv() {
            if self.sending != Some(id) {
                continue;
            }
            self.sending = None;
            let (status, time_ms) = match &r {
                Ok(resp) => (resp.status, resp.time_ms),
                Err(_) => (0, 0),
            };
            self.history.push(HistoryEntry {
                request: self.current.clone(),
                when: now(),
                status,
                time_ms,
            });
            if let Some(s) = &self.store
                && let Err(e) = s.save_history(&self.history)
            {
                self.message = Some((format!("History not saved: {e}"), true));
            }
            self.pretty = match &r {
                Ok(resp) if resp.is_json() => pretty_json(&resp.body),
                _ => None,
            };
            self.response = Some(r);
        }
    }

    fn save_collections(&mut self, which: usize) {
        let Some(s) = &self.store else {
            return;
        };
        if let Some(c) = self.collections.get(which)
            && let Err(e) = s.save_collection(c)
        {
            self.say(format!("Not saved: {e}"), true);
        }
    }

    /// Ctrl+S: back into the collection it came from, or into the first
    /// collection (made if there is none).
    fn save_request(&mut self) {
        let (ci, ri) = match self.origin {
            Some((c, r))
                if self
                    .collections
                    .get(c)
                    .is_some_and(|x| r < x.requests.len()) =>
            {
                (c, Some(r))
            }
            _ => {
                if self.collections.is_empty() {
                    self.collections.push(Collection {
                        name: "My requests".into(),
                        requests: Vec::new(),
                    });
                }
                (0, None)
            }
        };
        let reqs = &mut self.collections[ci].requests;
        let ri = match ri {
            Some(r) => {
                reqs[r] = self.current.clone();
                r
            }
            None => {
                reqs.push(self.current.clone());
                reqs.len() - 1
            }
        };
        self.origin = Some((ci, ri));
        self.saved = Some(self.current.clone());
        self.save_collections(ci);
        let name = self.collections[ci].name.clone();
        if !matches!(self.message, Some((_, true))) {
            self.say(format!("Saved to {name}"), false);
        }
    }

    fn open(&mut self, r: Request, origin: Option<(usize, usize)>) {
        self.saved = origin.map(|_| r.clone());
        self.current = r;
        self.origin = origin;
        self.response = None;
        self.pretty = None;
    }

    fn side_action(&mut self, a: SideAction) {
        match a {
            SideAction::Open(c, r) => {
                if let Some(req) = self.collections.get(c).and_then(|x| x.requests.get(r)) {
                    self.open(req.clone(), Some((c, r)));
                }
            }
            SideAction::NewRequest(c) => {
                if let Some(col) = self.collections.get_mut(c) {
                    col.requests.push(Request::default());
                    let r = col.requests.len() - 1;
                    self.save_collections(c);
                    self.open(Request::default(), Some((c, r)));
                }
            }
            SideAction::DeleteRequest(c, r) => {
                if let Some(col) = self.collections.get_mut(c)
                    && r < col.requests.len()
                {
                    col.requests.remove(r);
                    self.save_collections(c);
                    match self.origin {
                        Some((oc, or)) if oc == c && or == r => {
                            self.origin = None;
                            self.saved = None;
                        }
                        Some((oc, or)) if oc == c && or > r => self.origin = Some((oc, or - 1)),
                        _ => {}
                    }
                }
            }
            SideAction::DeleteCollection(c) => {
                if c < self.collections.len() {
                    let col = self.collections.remove(c);
                    if let Some(s) = &self.store
                        && let Err(e) = s.delete_collection(&col.name)
                    {
                        self.say(e, true);
                    }
                    self.origin = match self.origin {
                        Some((oc, _)) if oc == c => None,
                        Some((oc, or)) if oc > c => Some((oc - 1, or)),
                        o => o,
                    };
                }
            }
            SideAction::FromHistory(i) => {
                if let Some(h) = self.history.entries.get(i) {
                    self.open(h.request.clone(), None);
                }
            }
            SideAction::ClearHistory => {
                self.history.entries.clear();
                if let Some(s) = &self.store {
                    let _ = s.save_history(&self.history);
                }
            }
        }
    }

    // ---- left: collections and history --------------------------------------

    fn sidebar(&mut self, ui: &mut Ui) -> Option<SideAction> {
        let mut act = None;
        ui.horizontal(|ui| {
            widgets::text(ui, "COLLECTIONS", theme::semibold(11.0), theme::text_dim());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .small_button("+")
                    .on_hover_text("New collection")
                    .clicked()
                {
                    self.dialog = Some(Dialog::NewCollection(String::new()));
                }
            });
        });
        ScrollArea::vertical()
            .id_salt("side")
            .auto_shrink([false, false])
            .max_height(ui.available_height() * 0.62)
            .show(ui, |ui| {
                if self.collections.is_empty() {
                    widgets::text(
                        ui,
                        "No collections yet. Ctrl+S saves the request into a new one.",
                        theme::ui_font(12.0),
                        theme::text_dim(),
                    );
                }
                for (ci, c) in self.collections.iter().enumerate() {
                    let head = egui::CollapsingHeader::new(
                        RichText::new(&c.name).font(theme::semibold(13.0)),
                    )
                    .id_salt(("col", ci, &c.name))
                    .default_open(true)
                    .show(ui, |ui| {
                        for (ri, r) in c.requests.iter().enumerate() {
                            let selected = self.origin == Some((ci, ri));
                            ui.horizontal(|ui| {
                                widgets::text(
                                    ui,
                                    format!("{:<6}", r.method.as_str()),
                                    theme::mono(11.0),
                                    method_color(r.method),
                                );
                                if ui.selectable_label(selected, &r.name).clicked() {
                                    act = Some(SideAction::Open(ci, ri));
                                }
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui
                                            .small_button("✕")
                                            .on_hover_text("Delete request")
                                            .clicked()
                                        {
                                            act = Some(SideAction::DeleteRequest(ci, ri));
                                        }
                                    },
                                );
                            });
                        }
                        if ui.small_button("+ Request").clicked() {
                            act = Some(SideAction::NewRequest(ci));
                        }
                    });
                    head.header_response.context_menu(|ui| {
                        if ui.button("Delete collection").clicked() {
                            act = Some(SideAction::DeleteCollection(ci));
                            ui.close();
                        }
                    });
                }
            });
        widgets::hairline(ui);
        ui.horizontal(|ui| {
            widgets::text(ui, "HISTORY", theme::semibold(11.0), theme::text_dim());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if !self.history.entries.is_empty() && ui.small_button("Clear").clicked() {
                    act = Some(SideAction::ClearHistory);
                }
            });
        });
        ScrollArea::vertical()
            .id_salt("history")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (i, h) in self.history.entries.iter().enumerate() {
                    ui.horizontal(|ui| {
                        let code = if h.status == 0 {
                            "ERR".to_owned()
                        } else {
                            h.status.to_string()
                        };
                        widgets::text(ui, code, theme::mono(11.0), status_color(h.status));
                        widgets::text(
                            ui,
                            h.request.method.as_str(),
                            theme::mono(11.0),
                            method_color(h.request.method),
                        );
                        let label = crate::model::short_name(&h.request.url);
                        if ui
                            .selectable_label(false, RichText::new(label).font(theme::mono(11.5)))
                            .on_hover_text(&h.request.url)
                            .clicked()
                        {
                            act = Some(SideAction::FromHistory(i));
                        }
                    });
                }
            });
        act
    }

    // ---- middle: the request ---------------------------------------------------

    fn request(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        ui.horizontal(|ui| {
            let r = &mut self.current;
            if let Some(n) = widgets::text_input(ui, "req_name", &r.name, 260.0, "Name", false) {
                r.name = n;
            }
            let dirty = self.saved.as_ref() != Some(&self.current);
            if dirty {
                widgets::text(ui, "● unsaved", theme::ui_font(12.0), theme::warning());
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::button(ui, widgets::ButtonKind::Secondary, "Copy as curl").clicked() {
                    match self.current.prepare(&self.vars()) {
                        Ok(p) => {
                            ui.ctx().copy_text(export_curl(&p));
                            self.say("Copied the curl command", false);
                        }
                        Err(e) => self.say(e, true),
                    }
                }
                if widgets::button(ui, widgets::ButtonKind::Secondary, "Save").clicked() {
                    self.save_request();
                }
            });
        });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let r = &mut self.current;
            let options: Vec<(&str, bool)> = Method::ALL
                .iter()
                .map(|m| (m.as_str(), *m == r.method))
                .collect();
            if let Some(i) = widgets::dropdown(ui, "method", r.method.as_str(), 90.0, &options) {
                r.method = Method::ALL[i];
            }
            let w = (ui.available_width() - 100.0).max(200.0);
            if let Some(u) = widgets::text_input(
                ui,
                "url",
                &r.url,
                w,
                "https://api.example.com/v1/items   ({{base}} for variables)",
                true,
            ) {
                r.url = u;
            }
            let label = if self.sending.is_some() {
                "Sending…"
            } else {
                "Send"
            };
            if widgets::button(ui, widgets::ButtonKind::Accent, label)
                .on_hover_text("Ctrl+Enter")
                .clicked()
            {
                self.send(&ctx);
            }
        });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let count =
                |l: &[KeyValue]| l.iter().filter(|k| k.enabled && !k.key.is_empty()).count();
            let tabs = [
                (
                    ReqTab::Params,
                    format!("Params ({})", count(&self.current.params)),
                ),
                (
                    ReqTab::Headers,
                    format!("Headers ({})", count(&self.current.headers)),
                ),
                (ReqTab::Body, "Body".into()),
                (ReqTab::Auth, "Auth".into()),
                (ReqTab::Options, "Options".into()),
            ];
            for (t, label) in tabs {
                if widgets::header_tab(ui, &label, self.req_tab == t).clicked() {
                    self.req_tab = t;
                }
            }
        });
        widgets::hairline(ui);
        ScrollArea::vertical()
            .id_salt("req_body")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let r = &mut self.current;
                match self.req_tab {
                    ReqTab::Params => kv_table(ui, "params", &mut r.params, "name", "value"),
                    ReqTab::Headers => kv_table(ui, "headers", &mut r.headers, "Header", "value"),
                    ReqTab::Body => body_editor(ui, r),
                    ReqTab::Auth => auth_editor(ui, r),
                    ReqTab::Options => {
                        if widgets::checkbox(ui, r.follow_redirects, "Follow redirects").clicked() {
                            r.follow_redirects = !r.follow_redirects;
                        }
                        widgets::text(
                            ui,
                            format!(
                                "Requests time out after {} s. Only http:// and https:// are sent.",
                                send::TIMEOUT_S
                            ),
                            theme::ui_font(12.0),
                            theme::text_dim(),
                        );
                    }
                }
            });
    }

    // ---- bottom: the response ---------------------------------------------------

    fn response(&mut self, ui: &mut Ui) {
        let Some(r) = &self.response else {
            ui.centered_and_justified(|ui| {
                let hint = if self.sending.is_some() {
                    "Waiting for the response…"
                } else {
                    "Send a request (Ctrl+Enter) to see the response here."
                };
                widgets::text(ui, hint, theme::ui_font(13.0), theme::text_dim());
            });
            return;
        };
        let resp = match r {
            Err(e) => {
                widgets::text(ui, "Request failed", theme::semibold(14.0), theme::error());
                widgets::text(ui, e, theme::mono(12.5), theme::text());
                return;
            }
            Ok(resp) => resp,
        };
        let mut copy = None;
        ui.horizontal(|ui| {
            widgets::text(
                ui,
                format!("{} {}", resp.status, resp.reason),
                theme::semibold(14.0),
                status_color(resp.status),
            );
            for s in [
                format!("{} ms", resp.time_ms),
                human_size(resp.size),
                format!("{} headers", resp.headers.len()),
            ] {
                widgets::text(ui, "·", theme::ui_font(13.0), theme::text_dim());
                widgets::text(ui, s, theme::ui_font(13.0), theme::text_secondary());
            }
            if resp.redirects > 0 {
                widgets::text(
                    ui,
                    format!("· {} redirect(s)", resp.redirects),
                    theme::ui_font(13.0),
                    theme::text_secondary(),
                );
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Copy body").clicked() {
                    copy = Some(self.pretty.clone().unwrap_or_else(|| resp.body.clone()));
                }
                for (t, l) in [
                    (RespTab::Raw, "Raw"),
                    (RespTab::Headers, "Headers"),
                    (RespTab::Body, "Body"),
                ] {
                    if widgets::header_tab(ui, l, self.resp_tab == t).clicked() {
                        self.resp_tab = t;
                    }
                }
            });
        });
        widgets::hairline(ui);
        ScrollArea::both()
            .id_salt("resp")
            .auto_shrink([false, false])
            .show(ui, |ui| match self.resp_tab {
                RespTab::Body => {
                    let text = self.pretty.as_deref().unwrap_or(&resp.body);
                    if self.pretty.is_some() {
                        ui.label(json_job(text));
                    } else {
                        ui.label(
                            RichText::new(text)
                                .font(theme::mono(12.5))
                                .color(theme::text()),
                        );
                    }
                }
                RespTab::Headers => {
                    egui::Grid::new("resp_headers")
                        .striped(true)
                        .show(ui, |ui| {
                            for (k, v) in &resp.headers {
                                ui.label(
                                    RichText::new(k)
                                        .font(theme::mono(12.0))
                                        .color(theme::syntax::ty()),
                                );
                                ui.label(
                                    RichText::new(v)
                                        .font(theme::mono(12.0))
                                        .color(theme::text()),
                                );
                                ui.end_row();
                            }
                        });
                }
                RespTab::Raw => {
                    ui.label(
                        RichText::new(&resp.body)
                            .font(theme::mono(12.5))
                            .color(theme::text()),
                    );
                }
            });
        if let Some(c) = copy {
            ui.ctx().copy_text(c);
            self.say("Copied the response body", false);
        }
    }

    // ---- dialogs ---------------------------------------------------------------

    fn dialogs(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.dialog.take() else {
            return;
        };
        let mut open = true;
        let mut done = false;
        let rename = matches!(d, Dialog::Rename(_));
        match &mut d {
            Dialog::Import(text) => {
                egui::Window::new("Import from curl")
                    .open(&mut open)
                    .collapsible(false)
                    .default_width(560.0)
                    .show(ctx, |ui| {
                        widgets::text(
                            ui,
                            "Paste a curl command (for example from a browser's Copy as cURL).",
                            theme::ui_font(12.0),
                            theme::text_secondary(),
                        );
                        ui.add(
                            TextEdit::multiline(text)
                                .font(theme::mono(12.0))
                                .desired_rows(8)
                                .desired_width(f32::INFINITY),
                        );
                        if widgets::button(ui, widgets::ButtonKind::Accent, "Import").clicked() {
                            match import_curl(text) {
                                Ok(r) => {
                                    self.open(r, None);
                                    self.say("Imported: Ctrl+S saves it into a collection", false);
                                    done = true;
                                }
                                Err(e) => self.say(e, true),
                            }
                        }
                    });
            }
            Dialog::NewCollection(name) | Dialog::Rename(name) => {
                let title = if rename {
                    "Rename request"
                } else {
                    "New collection"
                };
                egui::Window::new(title)
                    .open(&mut open)
                    .collapsible(false)
                    .show(ctx, |ui| {
                        if let Some(n) =
                            widgets::text_input(ui, "dlg_name", name, 300.0, "Name", false)
                        {
                            *name = n;
                        }
                        if widgets::button(ui, widgets::ButtonKind::Accent, "OK").clicked()
                            && !name.trim().is_empty()
                        {
                            done = true;
                        }
                    });
                if done {
                    let name = name.trim().to_owned();
                    if rename {
                        self.current.name = name;
                    } else if self
                        .collections
                        .iter()
                        .any(|c| crate::store::slug(&c.name) == crate::store::slug(&name))
                    {
                        self.say("A collection with that name exists", true);
                    } else {
                        self.collections.push(Collection {
                            name,
                            requests: Vec::new(),
                        });
                        let i = self.collections.len() - 1;
                        self.save_collections(i);
                    }
                }
            }
            Dialog::Environments { selected } => {
                let mut changed = false;
                egui::Window::new("Environments")
                    .open(&mut open)
                    .collapsible(false)
                    .default_width(620.0)
                    .show(ctx, |ui| {
                        widgets::text(
                            ui,
                            "{{name}} in a URL, header, body or auth is replaced by the active environment's value. \
                             A value $env:NAME is read from the environment variable NAME when sending, so secrets need not be saved.",
                            theme::ui_font(12.0),
                            theme::text_secondary(),
                        );
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            for (i, e) in self.envs.environments.iter().enumerate() {
                                if widgets::header_tab(ui, &e.name, *selected == i).clicked() {
                                    *selected = i;
                                }
                            }
                            if ui.button("+ Environment").clicked() {
                                let n = self.envs.environments.len() + 1;
                                self.envs.environments.push(Environment {
                                    name: format!("env{n}"),
                                    vars: vec![KeyValue::default()],
                                });
                                *selected = self.envs.environments.len() - 1;
                                changed = true;
                            }
                        });
                        widgets::hairline(ui);
                        let mut remove = false;
                        if let Some(e) = self.envs.environments.get_mut(*selected) {
                            ui.horizontal(|ui| {
                                widgets::field_label(ui, "Name");
                                let old = e.name.clone();
                                if let Some(n) = widgets::text_input(ui, ("env_name", *selected), &e.name, 220.0, "", false) {
                                    e.name = n;
                                    if self.envs.active.as_deref() == Some(old.as_str()) {
                                        self.envs.active = Some(e.name.clone());
                                    }
                                    changed = true;
                                }
                                if ui.button("Delete").clicked() {
                                    remove = true;
                                }
                            });
                            let before = e.vars.clone();
                            kv_table(ui, ("env", *selected), &mut e.vars, "variable", "value or $env:NAME");
                            changed |= before != e.vars;
                        }
                        if remove && *selected < self.envs.environments.len() {
                            let e = self.envs.environments.remove(*selected);
                            if self.envs.active.as_deref() == Some(e.name.as_str()) {
                                self.envs.active = None;
                            }
                            *selected = selected.saturating_sub(1);
                            changed = true;
                        }
                    });
                if changed
                    && let Some(s) = &self.store
                    && let Err(e) = s.save_environments(&self.envs)
                {
                    self.say(format!("Environments not saved: {e}"), true);
                }
            }
        }
        if open && !done {
            self.dialog = Some(d);
        }
    }

    fn header(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(20.0, 20.0), egui::Sense::hover());
            icons::paint(ui.painter(), r, Icon::Logo, crate::ACCENT);
            widgets::text(
                ui,
                "Daedalus API",
                theme::semibold(15.0),
                theme::text_emphasis(),
            );
            ui.add_space(16.0);
            widgets::field_label(ui, "Environment");
            let names: Vec<String> = self
                .envs
                .environments
                .iter()
                .map(|e| e.name.clone())
                .collect();
            let active = self
                .envs
                .active
                .clone()
                .unwrap_or_else(|| "No environment".into());
            let mut options: Vec<(&str, bool)> =
                vec![("No environment", self.envs.active.is_none())];
            options.extend(
                names
                    .iter()
                    .map(|n| (n.as_str(), self.envs.active.as_deref() == Some(n.as_str()))),
            );
            if let Some(i) = widgets::dropdown(ui, "env_pick", &active, 170.0, &options) {
                self.envs.active = names.get(i.wrapping_sub(1)).cloned().filter(|_| i > 0);
                if let Some(s) = &self.store {
                    let _ = s.save_environments(&self.envs);
                }
            }
            if ui.button("Edit…").clicked() {
                self.dialog = Some(Dialog::Environments { selected: 0 });
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(up) = &mut self.updates {
                    ui.menu_button("⋯", |ui| {
                        if ui.button("Check for Updates…").clicked() {
                            up.check_now();
                            ui.close();
                        }
                        let mut auto = up.auto();
                        if ui
                            .checkbox(&mut auto, "Check for updates at startup")
                            .changed()
                        {
                            up.set_auto(auto);
                        }
                    });
                }
                if ui.button("Import curl…").clicked() {
                    self.dialog = Some(Dialog::Import(String::new()));
                }
                if ui.button("New request").clicked() {
                    self.open(Request::default(), None);
                }
                if ui.button("Rename…").clicked() {
                    self.dialog = Some(Dialog::Rename(self.current.name.clone()));
                }
            });
        });
    }
}

/// Editable key/value rows with an enabled box; a blank row is kept at
/// the end to type into.
fn kv_table(
    ui: &mut Ui,
    salt: impl std::hash::Hash + std::fmt::Debug + Copy,
    rows: &mut Vec<KeyValue>,
    key_hint: &str,
    value_hint: &str,
) {
    if rows
        .last()
        .is_none_or(|r| !r.key.is_empty() || !r.value.is_empty())
    {
        rows.push(KeyValue::default());
    }
    let mut remove = None;
    let w = ((ui.available_width() - 90.0) / 2.0).max(120.0);
    egui::Grid::new(ui.scope_id().with(("kv", salt)))
        .num_columns(4)
        .spacing(vec2(6.0, 4.0))
        .show(ui, |ui| {
            let last = rows.len() - 1;
            for (i, r) in rows.iter_mut().enumerate() {
                ui.checkbox(&mut r.enabled, "");
                ui.add(
                    TextEdit::singleline(&mut r.key)
                        .font(theme::mono(12.0))
                        .hint_text(key_hint)
                        .desired_width(w),
                );
                ui.add(
                    TextEdit::singleline(&mut r.value)
                        .font(theme::mono(12.0))
                        .hint_text(value_hint)
                        .desired_width(w),
                );
                if i != last && ui.small_button("✕").clicked() {
                    remove = Some(i);
                }
                ui.end_row();
            }
        });
    if let Some(i) = remove {
        rows.remove(i);
    }
}

fn body_editor(ui: &mut Ui, r: &mut Request) {
    ui.horizontal(|ui| {
        for (k, l) in [
            (BodyKind::None, "None"),
            (BodyKind::Json, "JSON"),
            (BodyKind::Form, "Form"),
            (BodyKind::Raw, "Raw"),
        ] {
            if ui.radio(r.body_kind == k, l).clicked() {
                r.body_kind = k;
            }
        }
        if r.body_kind == BodyKind::Json && ui.button("Format").clicked() {
            match pretty_json(&r.body) {
                Some(p) => r.body = p,
                None => r.body = r.body.trim().to_owned(),
            }
        }
    });
    match r.body_kind {
        BodyKind::None => {
            widgets::text(
                ui,
                "This request has no body.",
                theme::ui_font(12.0),
                theme::text_dim(),
            );
        }
        BodyKind::Form => kv_table(ui, "form", &mut r.form, "field", "value"),
        BodyKind::Json | BodyKind::Raw => {
            ui.add(
                TextEdit::multiline(&mut r.body)
                    .font(theme::mono(12.5))
                    .code_editor()
                    .desired_rows(10)
                    .desired_width(f32::INFINITY),
            );
            if r.body_kind == BodyKind::Json
                && !r.body.trim().is_empty()
                && !r.body.contains("{{")
                && pretty_json(&r.body).is_none()
            {
                widgets::text(ui, "Not valid JSON", theme::ui_font(12.0), theme::warning());
            }
        }
    }
}

fn auth_editor(ui: &mut Ui, r: &mut Request) {
    ui.horizontal(|ui| {
        let kind = match r.auth {
            Auth::None => 0,
            Auth::Bearer { .. } => 1,
            Auth::Basic { .. } => 2,
        };
        for (i, l) in ["None", "Bearer token", "Basic"].into_iter().enumerate() {
            if ui.radio(kind == i, l).clicked() && kind != i {
                r.auth = match i {
                    1 => Auth::Bearer {
                        token: String::new(),
                    },
                    2 => Auth::Basic {
                        user: String::new(),
                        password: String::new(),
                    },
                    _ => Auth::None,
                };
            }
        }
    });
    let w = 360.0;
    match &mut r.auth {
        Auth::None => {}
        Auth::Bearer { token } => {
            widgets::field_label(ui, "Token");
            ui.add(
                TextEdit::singleline(token)
                    .font(theme::mono(12.0))
                    .password(true)
                    .desired_width(w),
            );
        }
        Auth::Basic { user, password } => {
            widgets::field_label(ui, "User");
            ui.add(
                TextEdit::singleline(user)
                    .font(theme::mono(12.0))
                    .desired_width(w),
            );
            widgets::field_label(ui, "Password");
            ui.add(
                TextEdit::singleline(password)
                    .font(theme::mono(12.0))
                    .password(true)
                    .desired_width(w),
            );
        }
    }
    widgets::text(
        ui,
        "Saved requests are plain TOML files. Put secrets in an environment variable \
         ({{token}} with token = $env:MY_TOKEN) to keep them out of the files.",
        theme::ui_font(12.0),
        theme::text_dim(),
    );
}

/// JSON coloured like the editor: keys, strings, numbers, literals.
fn json_job(text: &str) -> egui::text::LayoutJob {
    use egui::text::{LayoutJob, TextFormat};
    let font = theme::mono(12.5);
    let mut job = LayoutJob::default();
    let fmt = |c: Color32| TextFormat::simple(font.clone(), c);
    let mut chars = text.char_indices().peekable();
    let mut plain_start = 0;
    let flush = |job: &mut LayoutJob, from: usize, to: usize| {
        if to > from {
            job.append(&text[from..to], 0.0, fmt(theme::text()));
        }
    };
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => {
                flush(&mut job, plain_start, i);
                let mut end = text.len();
                let mut esc = false;
                for (j, d) in chars.by_ref() {
                    if esc {
                        esc = false;
                    } else if d == '\\' {
                        esc = true;
                    } else if d == '"' {
                        end = j + 1;
                        break;
                    }
                }
                let is_key = text[end..].trim_start().starts_with(':');
                let color = if is_key {
                    theme::syntax::ty()
                } else {
                    theme::syntax::string()
                };
                job.append(&text[i..end], 0.0, fmt(color));
                plain_start = end;
            }
            '-' | '0'..='9' => {
                flush(&mut job, plain_start, i);
                let mut end = i + 1;
                while let Some(&(j, d)) = chars.peek() {
                    if d.is_ascii_digit() || matches!(d, '.' | 'e' | 'E' | '+' | '-') {
                        chars.next();
                        end = j + 1;
                    } else {
                        break;
                    }
                }
                job.append(&text[i..end], 0.0, fmt(theme::syntax::number()));
                plain_start = end;
            }
            't' | 'f' | 'n' => {
                let word = ["true", "false", "null"]
                    .into_iter()
                    .find(|w| text[i..].starts_with(w));
                if let Some(w) = word {
                    flush(&mut job, plain_start, i);
                    for _ in 1..w.len() {
                        chars.next();
                    }
                    job.append(w, 0.0, fmt(theme::syntax::keyword()));
                    plain_start = i + w.len();
                }
            }
            _ => {}
        }
    }
    flush(&mut job, plain_start, text.len());
    job
}

impl eframe::App for ApiApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.receive();
        if ctx.input_mut(|i| i.consume_shortcut(&SEND)) {
            self.send(&ctx);
        }
        if ctx.input_mut(|i| i.consume_shortcut(&SAVE)) {
            self.save_request();
        }
        egui::Panel::top("api_header")
            .frame(
                egui::Frame::new()
                    .fill(theme::bg_bar())
                    .inner_margin(egui::Margin::symmetric(12, 8)),
            )
            .show(ui, |ui| self.header(ui));
        if let Some(up) = &mut self.updates {
            up.poll();
            if up.should_show() {
                let mut action = None;
                egui::Panel::top("api_update").show(ui, |ui| {
                    action = widgets::update_bar(ui, up.state());
                });
                match action {
                    Some(UpdateAction::Install) => up.install(),
                    Some(UpdateAction::Dismiss) => up.dismiss(),
                    Some(UpdateAction::Restart) => match up.restart() {
                        Ok(()) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                        Err(e) => self.message = Some((e, true)),
                    },
                    None => {}
                }
            }
        }
        if let Some((m, err)) = self.message.clone() {
            egui::Panel::bottom("api_status")
                .frame(
                    egui::Frame::new()
                        .fill(theme::bg_bar())
                        .inner_margin(egui::Margin::symmetric(12, 4)),
                )
                .show(ui, |ui| {
                    let color = if err {
                        theme::error()
                    } else {
                        theme::text_secondary()
                    };
                    widgets::text(ui, m, theme::ui_font(12.0), color);
                });
        }
        let side = egui::Panel::left("api_side")
            .resizable(true)
            .default_size(270.0)
            .min_size(200.0)
            .frame(
                egui::Frame::new()
                    .fill(theme::bg_bar())
                    .inner_margin(egui::Margin::same(10)),
            )
            .show(ui, |ui| self.sidebar(ui))
            .inner;
        egui::Panel::bottom("api_response")
            .resizable(true)
            .default_size(360.0)
            .min_size(120.0)
            .frame(
                egui::Frame::new()
                    .fill(theme::bg_editor())
                    .inner_margin(egui::Margin::symmetric(14, 10)),
            )
            .show(ui, |ui| self.response(ui));
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(theme::bg_editor())
                    .inner_margin(egui::Margin::symmetric(14, 10)),
            )
            .show(ui, |ui| self.request(ui));
        if let Some(a) = side {
            self.side_action(a);
        }
        self.dialogs(&ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_colours() {
        assert_eq!(human_size(12), "12 B");
        assert_eq!(human_size(1536), "1.5 KB");
        assert_eq!(human_size(3 * 1_048_576), "3.0 MB");
        assert_eq!(status_color(204), theme::success());
        assert_eq!(status_color(404), theme::warning());
        assert_eq!(status_color(0), theme::error());
    }

    #[test]
    fn json_highlighting_keeps_every_character() {
        let t = "{\n  \"a\": [1, -2.5e3, true, null],\n  \"s\": \"x\\\"y\"\n}";
        let job = json_job(t);
        assert_eq!(job.text, t);
        assert!(job.sections.len() > 6);
    }
}
