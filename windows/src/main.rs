#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::cell::RefCell;
use std::collections::HashMap;
use std::net::TcpListener;
use std::ops::RangeInclusive;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Rect, Sense, Stroke, pos2, vec2};
use lucarne::camera;
use lucarne::net::{Link, PC_PORT, local_ip, new_code, preview};
use serde_json::{Value, json};

const YELLOW: Color32 = Color32::from_rgb(0xff, 0xd2, 0x3f);

fn main() -> eframe::Result {
    // Used by install-camera.ps1 -Remove.
    if std::env::args().any(|a| a == "--remove-camera") {
        std::process::exit(match camera::remove() {
            Ok(()) => 0,
            Err(_) => 1,
        });
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1180.0, 760.0])
            .with_min_inner_size([820.0, 520.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Lucarne",
        options,
        Box::new(|cc| Ok(Box::new(App::new(&cc.egui_ctx)))),
    )
}

struct App {
    link: Link,
    code: Arc<Mutex<String>>,
    ip: Option<String>,
    error: Option<String>,
    /// None while Windows creates the virtual camera, then why it is not there, if it is not.
    camera: Arc<Mutex<Option<Result<(), String>>>>,
    picture: Option<egui::TextureHandle>,
    /// Settings changed here, shown over the iPhone's until it has caught up.
    edits: HashMap<String, Edit>,
}

struct Edit {
    value: Value,
    changed: Instant,
    sent: Option<Instant>,
    waiting: bool,
}

impl App {
    fn new(ctx: &egui::Context) -> Self {
        let mut visuals = egui::Visuals::dark();
        visuals.panel_fill = Color32::from_rgb(0x10, 0x11, 0x14);
        visuals.selection.bg_fill = Color32::from_rgb(0x6b, 0x58, 0x12);
        visuals.selection.stroke.color = YELLOW;
        ctx.set_visuals(visuals);

        let repaint = ctx.clone();
        let link = Link::new(move || repaint.request_repaint());
        // A fixed code is only possible in debug builds, for the fake iPhone.
        let fixed = cfg!(debug_assertions)
            .then(|| std::env::var("LUCARNE_CODE").ok())
            .flatten();
        let saved = std::fs::read_to_string(code_file())
            .ok()
            .filter(|c| c.len() == 6);
        let code = Arc::new(Mutex::new(fixed.or(saved).unwrap_or_else(new_code)));
        save_code(&code.lock().unwrap());
        let mut error = None;
        match TcpListener::bind(("0.0.0.0", PC_PORT)) {
            Ok(listener) => link.listen(listener, code.clone()),
            Err(e) => error = Some(format!("Wi-Fi indisponible (port {PC_PORT}) : {e}")),
        }
        link.dial_usb();
        let camera = Arc::new(Mutex::new(None));
        let (outcome, repaint) = (camera.clone(), ctx.clone());
        camera::start(&link.camera, move |result| {
            *outcome.lock().unwrap() = Some(result);
            repaint.request_repaint();
        });
        App {
            link,
            code,
            ip: local_ip(),
            error,
            camera,
            picture: None,
            edits: HashMap::new(),
        }
    }

    fn edit(&mut self, key: &str, value: Value) {
        let sent = self.edits.get(key).and_then(|e| e.sent);
        let edit = Edit { value, changed: Instant::now(), sent, waiting: true };
        self.edits.insert(key.into(), edit);
    }

    /// Sends the changes, one per setting every 40 ms at most: dragging must not flood the iPhone.
    fn flush(&mut self, ctx: &egui::Context) {
        const PAUSE: Duration = Duration::from_millis(40);
        for (key, edit) in &mut self.edits {
            if !edit.waiting {
                continue;
            }
            if edit.sent.is_none_or(|sent| sent.elapsed() >= PAUSE) {
                self.link.send(&json!({"t": "set", "key": key, "value": edit.value}));
                (edit.waiting, edit.sent) = (false, Some(Instant::now()));
            } else {
                ctx.request_repaint_after(PAUSE);
            }
        }
        self.edits.retain(|_, e| e.waiting || e.changed.elapsed() < Duration::from_secs(1));
    }

    fn camera_status(&self, ui: &mut egui::Ui) {
        match &*self.camera.lock().unwrap() {
            None => ui.label("Démarrage de la caméra virtuelle…"),
            Some(Ok(())) => ui.label("Choisis la caméra « Lucarne » dans Discord, OBS ou Teams."),
            Some(Err(problem)) => ui.colored_label(Color32::LIGHT_RED, problem),
        };
    }

    fn pairing(&self, ui: &mut egui::Ui) {
        ui.vertical_centered(|ui| {
            ui.add_space(32.0);
            ui.heading("Connecte ton iPhone");
            ui.label("En USB : branche le câble et ouvre Lucarne sur l'iPhone.");
            ui.label("En Wi-Fi : touche « Scanner le code du PC » sur l'iPhone.");
            ui.add_space(16.0);
            let code = self.code.lock().unwrap().clone();
            // It changes after several wrong guesses.
            save_code(&code);
            match &self.ip {
                Some(ip) => {
                    qr(ui, &format!("lucarne://{ip}:{PC_PORT}/{code}"));
                    ui.add_space(12.0);
                    ui.label(format!("Saisie manuelle : adresse {ip}, code {code}"));
                }
                None => {
                    ui.label("Aucun réseau détecté : seul l'USB est disponible.");
                }
            }
            if let Some(error) = &self.error {
                ui.colored_label(Color32::LIGHT_RED, error);
            }
            ui.add_space(12.0);
            self.camera_status(ui);
        });
    }

    fn controls(&mut self, ui: &mut egui::Ui, via: &str, state: &mut Value) {
        ui.add_space(8.0);
        let battery = state["battery"]
            .as_i64()
            .map(|b| format!(" · batterie {b} %"));
        ui.label(format!(
            "iPhone connecté en {via}{}",
            battery.unwrap_or_default()
        ));
        if state["hot"] == true {
            ui.colored_label(Color32::LIGHT_RED, "L'iPhone chauffe : baisse la qualité.");
        }
        let (width, height, rate) = self.link.session.lock().unwrap().received;
        if width > 0 {
            ui.label(format!("Reçu : {width}×{height} à {rate} images/s"));
        }
        self.camera_status(ui);
        if ui.button("Arrêter").clicked() {
            self.link.send(&json!({"t": "stop"}));
        }
        ui.separator();

        let caps = state["caps"].clone();
        let Some(settings) = state.get_mut("settings") else {
            ui.label("En attente des réglages de l'iPhone…");
            return;
        };
        if settings["remoteAllowed"] == false {
            ui.label("Les réglages à distance sont désactivés sur l'iPhone.");
            return;
        }
        let changes = RefCell::new(Vec::new());
        let set = |key: &str, value: &Value| changes.borrow_mut().push((key.to_string(), value.clone()));

        ui.strong("Objectif");
        ui.horizontal_wrapped(|ui| {
            for (lens, label) in [
                ("ultra", "0,5×"),
                ("wide", "1×"),
                ("tele", "Télé"),
                ("front", "Avant"),
            ] {
                let available = caps["lenses"]
                    .as_array()
                    .is_some_and(|l| l.contains(&json!(lens)));
                if available
                    && ui
                        .selectable_label(settings["lens"] == lens, label)
                        .clicked()
                {
                    settings["lens"] = json!(lens);
                    set("lens", &settings["lens"]);
                }
            }
        });
        let zoom_max = caps["zoomMax"].as_f64().unwrap_or(1.0);
        slider(ui, settings, &set, "zoom", "Zoom", 1.0..=zoom_max);

        ui.separator();
        // What this lens can really do; an older iPhone app does not say.
        let modes = &caps["modes"];
        let resolutions: Vec<(Value, &str)> = [("720p", "720p"), ("1080p", "1080p"), ("4k", "4K")]
            .into_iter()
            .filter(|(key, _)| modes.get(key).is_some() || (modes.is_null() && *key != "4k"))
            .map(|(key, label)| (json!(key), label))
            .collect();
        choice(ui, settings, &set, "resolution", "Résolution", &resolutions);
        let rates = settings["resolution"].as_str().and_then(|r| modes[r].as_array());
        let rates: Vec<(Value, &str)> = [(24, "24"), (30, "30"), (60, "60"), (120, "120")]
            .into_iter()
            .filter(|(rate, _)| match rates {
                Some(rates) => rates.contains(&json!(rate)),
                None => *rate <= 60,
            })
            .map(|(rate, label)| (json!(rate), label))
            .collect();
        choice(ui, settings, &set, "fps", "Images par seconde", &rates);
        choice(
            ui,
            settings,
            &set,
            "quality",
            "Qualité",
            &[
                (json!("eco"), "Éco"),
                (json!("medium"), "Moyenne"),
                (json!("high"), "Élevée"),
                (json!("max"), "Maximale"),
            ],
        );
        choice(
            ui,
            settings,
            &set,
            "stabilization",
            "Stabilisation",
            &[
                (json!("off"), "Désactivée"),
                (json!("standard"), "Standard"),
                (json!("cinema"), "Cinéma (ajoute du retard)"),
            ],
        );
        choice(
            ui,
            settings,
            &set,
            "rotation",
            "Rotation",
            &[
                (json!(0), "0°"),
                (json!(90), "90°"),
                (json!(180), "180°"),
                (json!(270), "270°"),
            ],
        );

        ui.separator();
        choice(
            ui,
            settings,
            &set,
            "focusMode",
            "Mise au point",
            &[(json!("auto"), "Auto"), (json!("manual"), "Manuelle")],
        );
        if settings["focusMode"] == "manual" {
            slider(ui, settings, &set, "focus", "Distance", 0.0..=1.0);
        }
        toggle(
            ui,
            settings,
            &set,
            "exposureLocked",
            "Verrouiller l'exposition",
        );
        slider(ui, settings, &set, "exposureBias", "Luminosité", -3.0..=3.0);
        choice(
            ui,
            settings,
            &set,
            "wbMode",
            "Balance des blancs",
            &[(json!("auto"), "Auto"), (json!("manual"), "Manuelle")],
        );
        if settings["wbMode"] == "manual" {
            slider(
                ui,
                settings,
                &set,
                "temperature",
                "Température (K)",
                2500.0..=8000.0,
            );
        }
        if caps["torch"] == true {
            slider(ui, settings, &set, "torch", "Torche", 0.0..=1.0);
        }

        ui.separator();
        toggle(ui, settings, &set, "mirror", "Miroir");
        toggle(ui, settings, &set, "grid", "Grille de cadrage");
        toggle(
            ui,
            settings,
            &set,
            "blackScreen",
            "Noircir l'écran de l'iPhone",
        );
        ui.add_space(8.0);
        let reset = ui.button("Réinitialiser les réglages").clicked();
        for (key, value) in changes.into_inner() {
            self.edit(&key, value);
        }
        if reset {
            self.edits.clear();
            self.link.send(&json!({"t": "reset"}));
        }
    }

    fn preview(&mut self, ui: &mut egui::Ui, state: &Value) {
        let grid = state["settings"]["grid"] == true;
        // Converted here, not on the thread that decodes.
        let newest = self.link.session.lock().unwrap().picture.take();
        if let Some(frame) = newest.map(|picture| preview(&picture)) {
            let image =
                egui::ColorImage::from_rgba_premultiplied([frame.width, frame.height], &frame.rgba);
            match &mut self.picture {
                Some(picture) => picture.set(image, egui::TextureOptions::LINEAR),
                None => {
                    self.picture = Some(ui.ctx().load_texture(
                        "camera",
                        image,
                        egui::TextureOptions::LINEAR,
                    ))
                }
            }
        }
        let Some(picture) = &self.picture else {
            ui.centered_and_justified(|ui| ui.label("En attente de l'image…"));
            return;
        };
        let size = picture.resolution_vec2();
        let area = ui.available_rect_before_wrap();
        let scale = (area.width() / size.x).min(area.height() / size.y);
        let rect = Rect::from_center_size(area.center(), size * scale);
        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        ui.painter().image(picture.id(), rect, uv, Color32::WHITE);
        if grid {
            let line = Stroke::new(1.0, Color32::from_white_alpha(90));
            for i in [1.0 / 3.0, 2.0 / 3.0] {
                ui.painter()
                    .vline(rect.left() + rect.width() * i, rect.y_range(), line);
                ui.painter()
                    .hline(rect.x_range(), rect.top() + rect.height() * i, line);
            }
        }
        let click = ui.interact(rect, ui.scope_id().with("focus"), Sense::click());
        // The wheel zooms.
        let wheel = if click.hovered() { ui.input(|i| i.smooth_scroll_delta().y) } else { 0.0 };
        if wheel != 0.0 && state["settings"]["remoteAllowed"] != false {
            let max = state["caps"]["zoomMax"].as_f64().unwrap_or(1.0);
            let zoom = state["settings"]["zoom"].as_f64().unwrap_or(1.0);
            let zoom = (zoom * (wheel as f64 * 0.003).exp()).clamp(1.0, max.max(1.0));
            self.edit("zoom", json!(zoom));
        }
        if let Some(at) = click
            .on_hover_text("Cliquer pour faire la mise au point, molette pour zoomer")
            .interact_pointer_pos()
            && ui.input(|i| i.pointer.any_click())
        {
            let x = (at.x - rect.left()) / rect.width();
            let y = (at.y - rect.top()) / rect.height();
            self.link.send(&json!({"t": "focus", "x": x, "y": y}));
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let (via, mut state) = {
            let session = self.link.session.lock().unwrap();
            (session.via, session.state.clone())
        };
        let Some(via) = via else {
            self.picture = None;
            self.edits.clear();
            egui::CentralPanel::default().show(ui, |ui| self.pairing(ui));
            return;
        };
        for (key, edit) in &self.edits {
            if let Some(value) = state.get_mut("settings").and_then(|s| s.get_mut(key)) {
                *value = edit.value.clone();
            }
        }
        egui::Panel::right("controls")
            .exact_size(320.0)
            .show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| self.controls(ui, via, &mut state));
            });
        egui::CentralPanel::default().show(ui, |ui| self.preview(ui, &state));
        self.flush(ui.ctx());
    }
}

fn code_file() -> std::path::PathBuf {
    let base = std::env::var_os("APPDATA").map_or_else(std::env::temp_dir, Into::into);
    base.join("Lucarne").join("code")
}

/// Writes only when the code changed. A failure just means a new code next time.
fn save_code(code: &str) {
    // Never keep the fixed code of a development run.
    if cfg!(debug_assertions) {
        return;
    }
    let file = code_file();
    if std::fs::read_to_string(&file).is_ok_and(|saved| saved == code) {
        return;
    }
    if let Some(folder) = file.parent() {
        let _ = std::fs::create_dir_all(folder);
    }
    let _ = std::fs::write(file, code);
}

fn slider(
    ui: &mut egui::Ui,
    settings: &mut Value,
    set: &impl Fn(&str, &Value),
    key: &str,
    label: &str,
    range: RangeInclusive<f64>,
) {
    let mut value = settings[key].as_f64().unwrap_or(*range.start());
    ui.label(label);
    if ui
        .add(egui::Slider::new(&mut value, range).max_decimals(2))
        .changed()
    {
        settings[key] = json!(value);
        set(key, &settings[key]);
    }
}

fn toggle(
    ui: &mut egui::Ui,
    settings: &mut Value,
    set: &impl Fn(&str, &Value),
    key: &str,
    label: &str,
) {
    let mut on = settings[key] == true;
    if ui.checkbox(&mut on, label).changed() {
        settings[key] = json!(on);
        set(key, &settings[key]);
    }
}

fn choice(
    ui: &mut egui::Ui,
    settings: &mut Value,
    set: &impl Fn(&str, &Value),
    key: &str,
    label: &str,
    options: &[(Value, &str)],
) {
    let current = options
        .iter()
        .find(|o| o.0 == settings[key])
        .map_or("?", |o| o.1);
    egui::ComboBox::from_label(label)
        .selected_text(current)
        .show_ui(ui, |ui| {
            for (value, name) in options {
                if ui
                    .selectable_label(settings[key] == *value, *name)
                    .clicked()
                {
                    settings[key] = value.clone();
                    set(key, value);
                }
            }
        });
}

fn qr(ui: &mut egui::Ui, text: &str) {
    let Ok(code) = qrcode::QrCode::new(text) else {
        return;
    };
    let width = code.width();
    let module = (260.0 / width as f32).floor();
    let margin = module * 4.0;
    let (rect, response) = ui.allocate_exact_size(
        egui::Vec2::splat(module * width as f32 + margin * 2.0),
        Sense::hover(),
    );
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, "Code QR de connexion"));
    ui.painter().rect_filled(rect, 8.0, Color32::WHITE);
    for (i, color) in code.to_colors().iter().enumerate() {
        if *color == qrcode::Color::Dark {
            let corner = rect.min
                + vec2((i % width) as f32, (i / width) as f32) * module
                + egui::Vec2::splat(margin);
            ui.painter().rect_filled(
                Rect::from_min_size(corner, egui::Vec2::splat(module)),
                0.0,
                Color32::BLACK,
            );
        }
    }
}
