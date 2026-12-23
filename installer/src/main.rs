//! Hive-ai installer: one window, one button. It unpacks the embedded setup program, runs it silently
//! (the app starts by itself when it is done) and shows progress in its own dark window.
#![cfg_attr(not(test), windows_subsystem = "windows")]

use eframe::egui::{self, Color32, Pos2, Rect, Rounding, Stroke, Vec2};
use std::sync::{Arc, Mutex};
use std::time::Instant;

static PAYLOAD: &[u8] = include_bytes!(env!("HIVE_PAYLOAD_PATH"));

const BG: Color32 = Color32::from_rgb(0x15, 0x17, 0x1B);
const PANEL: Color32 = Color32::from_rgb(0x1F, 0x22, 0x28);
const HONEY: Color32 = Color32::from_rgb(0xF2, 0xB1, 0x34);
const TEXT: Color32 = Color32::from_rgb(0xEC, 0xEE, 0xF1);
const MUTED: Color32 = Color32::from_rgb(0x9A, 0xA1, 0xAD);
const ERR: Color32 = Color32::from_rgb(0xFF, 0x7B, 0x72);

#[derive(Clone, PartialEq)]
enum Stage {
    Ready,
    Working,
    Done,
    Failed(String),
}

struct App {
    stage: Arc<Mutex<Stage>>,
    started: Instant,
    closing_at: Option<Instant>,
}

/// Writes the payload next to the temp folder and runs it silently; returns when the setup program exits.
fn install() -> Result<(), String> {
    if PAYLOAD.len() < 1_000_000 {
        return Err("В установщике нет данных программы (это тестовая сборка)".into());
    }
    let path = std::env::temp_dir().join(format!("Hive-ai-core-{}.exe", std::process::id()));
    std::fs::write(&path, PAYLOAD).map_err(|e| format!("Не удалось распаковать установщик: {e}"))?;
    let mut cmd = std::process::Command::new(&path);
    cmd.arg("/S");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let status = cmd.status().map_err(|e| format!("Не удалось запустить установку: {e}"));
    let _ = std::fs::remove_file(&path);
    match status? {
        s if s.success() => Ok(()),
        s => Err(format!("Установка завершилась с кодом {}. Закройте Hive-ai, если он открыт, и повторите.", s.code().unwrap_or(-1))),
    }
}

fn hexagon(center: Pos2, r: f32) -> Vec<Pos2> {
    (0..6).map(|i| {
        let a = std::f32::consts::PI / 3.0 * i as f32 + std::f32::consts::PI / 6.0;
        Pos2::new(center.x + r * a.cos(), center.y + r * a.sin())
    }).collect()
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        let stage = self.stage.lock().map(|s| s.clone()).unwrap_or(Stage::Ready);
        if stage == Stage::Done && self.closing_at.is_none() {
            self.closing_at = Some(Instant::now());
        }
        if self.closing_at.is_some_and(|t| t.elapsed().as_millis() > 1800) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if matches!(stage, Stage::Working | Stage::Done) {
            ctx.request_repaint();
        }
        egui::CentralPanel::default().frame(egui::Frame::none().fill(BG).stroke(Stroke::new(1.0_f32, Color32::from_rgb(0x2C, 0x30, 0x38)))).show(ctx, |ui| {
            let full = ui.max_rect();
            // the window has no frame of its own: the top strip moves it, the cross closes it
            let bar = Rect::from_min_size(full.min, Vec2::new(full.width() - 40.0, 36.0));
            if ui.interact(bar, egui::Id::new("drag"), egui::Sense::click_and_drag()).drag_started() {
                ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
            }
            let x = Rect::from_min_size(Pos2::new(full.max.x - 40.0, full.min.y), Vec2::new(40.0, 36.0));
            let xr = ui.interact(x, egui::Id::new("close"), egui::Sense::click());
            ui.painter().text(x.center(), egui::Align2::CENTER_CENTER, "✕", egui::FontId::proportional(14.0), if xr.hovered() { TEXT } else { MUTED });
            if xr.clicked() && stage != Stage::Working {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }

            // honeycomb mark: one filled cell between two outlined ones
            let c = Pos2::new(full.center().x, full.min.y + 84.0);
            let p = ui.painter();
            for (dx, filled) in [(-34.0, false), (0.0, true), (34.0, false)] {
                let center = Pos2::new(c.x + dx, c.y + if dx == 0.0 { 0.0 } else { 19.0 });
                let pts = hexagon(center, 21.0);
                if filled {
                    p.add(egui::Shape::convex_polygon(pts, HONEY, Stroke::NONE));
                } else {
                    p.add(egui::Shape::closed_line(pts, Stroke::new(2.0_f32, HONEY.gamma_multiply(0.6))));
                }
            }
            p.text(Pos2::new(full.center().x, full.min.y + 150.0), egui::Align2::CENTER_CENTER, "Hive-ai", egui::FontId::proportional(30.0), TEXT);
            let (sub, sub_col) = match &stage {
                Stage::Ready => ("Бесплатный ИИ, который работает на вашем компьютере".to_string(), MUTED),
                Stage::Working => ("Устанавливаю… это займёт меньше минуты".to_string(), MUTED),
                Stage::Done => ("Готово. Hive-ai запускается".to_string(), HONEY),
                Stage::Failed(e) => (e.clone(), ERR),
            };
            let galley = p.layout(sub, egui::FontId::proportional(14.0), sub_col, full.width() - 80.0);
            p.galley(Pos2::new(full.center().x - galley.size().x / 2.0, full.min.y + 176.0), galley, sub_col);

            let area = Rect::from_center_size(Pos2::new(full.center().x, full.min.y + 244.0), Vec2::new(300.0, 44.0));
            match &stage {
                Stage::Ready | Stage::Failed(_) => {
                    let resp = ui.interact(area, egui::Id::new("go"), egui::Sense::click());
                    let fill = if resp.hovered() { HONEY } else { HONEY.gamma_multiply(0.9) };
                    ui.painter().rect_filled(area, Rounding::same(10.0), fill);
                    let label = if matches!(stage, Stage::Failed(_)) { "Повторить" } else { "Установить" };
                    ui.painter().text(area.center(), egui::Align2::CENTER_CENTER, label, egui::FontId::proportional(16.0), Color32::from_rgb(0x1A, 0x14, 0x05));
                    if resp.clicked() {
                        *self.stage.lock().unwrap() = Stage::Working;
                        self.started = Instant::now();
                        let st = self.stage.clone();
                        std::thread::spawn(move || {
                            let r = install();
                            *st.lock().unwrap() = match r { Ok(()) => Stage::Done, Err(e) => Stage::Failed(e) };
                        });
                    }
                }
                Stage::Working | Stage::Done => {
                    let track = Rect::from_center_size(area.center(), Vec2::new(300.0, 8.0));
                    ui.painter().rect_filled(track, Rounding::same(4.0), PANEL);
                    if stage == Stage::Done {
                        ui.painter().rect_filled(track, Rounding::same(4.0), HONEY);
                    } else {
                        // a moving block: the silent setup program reports no percentage
                        let t = self.started.elapsed().as_secs_f32();
                        let w = 90.0;
                        let pos = ((t * 0.9).sin() * 0.5 + 0.5) * (track.width() - w);
                        let seg = Rect::from_min_size(Pos2::new(track.min.x + pos, track.min.y), Vec2::new(w, 8.0));
                        ui.painter().rect_filled(seg, Rounding::same(4.0), HONEY);
                    }
                }
            }
            ui.painter().text(Pos2::new(full.center().x, full.max.y - 18.0), egui::Align2::CENTER_CENTER, "Установка для текущего пользователя, права администратора не нужны", egui::FontId::proportional(11.0), MUTED.gamma_multiply(0.7));
        });
    }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([520.0, 340.0])
            .with_resizable(false)
            .with_decorations(false)
            .with_title("Установка Hive-ai")
            .with_position(Pos2::new(0.0, 0.0)),
        centered: true,
        ..Default::default()
    };
    eframe::run_native(
        "Установка Hive-ai",
        options,
        Box::new(|cc| {
            cc.egui_ctx.set_visuals(egui::Visuals::dark());
            Ok(Box::new(App { stage: Arc::new(Mutex::new(Stage::Ready)), started: Instant::now(), closing_at: None }))
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hexagon_has_six_points_on_the_circle() {
        let h = hexagon(Pos2::new(10.0, 10.0), 5.0);
        assert_eq!(h.len(), 6);
        assert!(h.iter().all(|p| ((p.x - 10.0).powi(2) + (p.y - 10.0).powi(2)).sqrt() - 5.0 < 0.001));
    }

    #[test]
    fn an_empty_payload_is_refused_with_a_clear_message() {
        assert!(install().unwrap_err().contains("тестовая сборка"));
    }
}
