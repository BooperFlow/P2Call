//! Оверлей в Linux: окошко GTK на дисплее X11.
//!
//! Wayland не даёт программе держать окно поверх других. Но внутри него работает XWayland, и окно
//! оттуда, которым не управляет оконный менеджер, лежит выше всех, даже полноэкранных. Поэтому
//! приложение остаётся на Wayland, а оверлей открывает второй дисплей — X11.

use std::cell::RefCell;
use std::collections::HashMap;
use std::f64::consts::{PI, TAU};
use std::fmt::Write;

use anyhow::{Context, Result};
use gtk::prelude::*;
use gtk::{cairo, gdk, gdk_pixbuf};
use p2c_core::Corner;

use super::{Paint, Row, Scene};
use crate::app::App;

const FACE: i32 = 26;
const EDGE: i32 = 20;

thread_local! {
    static WINDOW: RefCell<Option<Window>> = const { RefCell::new(None) };
}

struct Window {
    display: gdk::Display,
    window: gtk::Window,
    list: gtk::Box,
    style: gtk::CssProvider,
    paint: Option<Paint>,
    faces: HashMap<String, Option<gdk_pixbuf::Pixbuf>>,
}

/// Есть ли где показать оверлей.
pub async fn allowed(_: bool) -> Result<bool> {
    Ok(std::env::var_os("DISPLAY").is_some_and(|name| !name.is_empty()))
}

pub fn show(app: &App, scene: Option<Scene>) {
    let Ok(handle) = app.handle() else { return };
    let _ = handle.run_on_main_thread(move || {
        WINDOW.with_borrow_mut(|place| {
            let Some(scene) = scene else {
                // Соединение с дисплеем остаётся: закрывать их GTK умеет плохо.
                if let Some(window) = place {
                    window.window.hide();
                    window.faces.clear();
                }
                return;
            };
            if place.is_none() {
                match Window::open() {
                    Ok(window) => *place = Some(window),
                    Err(error) => return tracing::warn!("оверлей: {error:#}"),
                }
            }
            if let Some(window) = place {
                window.draw(&scene);
            }
        });
    });
}

impl Window {
    fn open() -> Result<Self> {
        let usual = gdk::Display::default().filter(|one| one.type_().name() == "GdkX11Display");
        let display = match usual {
            Some(display) => display,
            None => {
                let name = std::env::var("DISPLAY").context("дисплея X11 нет")?;
                gdk::Display::open(&name).context("дисплей X11 не открылся")?
            }
        };
        let screen = display.default_screen();
        let window = gtk::Window::new(gtk::WindowType::Popup);
        window.set_screen(&screen);
        if let Some(visual) = screen.rgba_visual() {
            window.set_visual(Some(&visual));
        }
        window.set_app_paintable(true);
        window.set_accept_focus(false);
        window.set_title("P2Call");
        window.set_widget_name("p2call-overlay");
        // Нажатия проходят насквозь.
        window.connect_realize(|window| {
            if let Some(surface) = window.window() {
                surface.input_shape_combine_region(&cairo::Region::create(), 0, 0);
            }
        });
        let list = gtk::Box::new(gtk::Orientation::Vertical, 4);
        window.add(&list);
        let style = gtk::CssProvider::new();
        gtk::StyleContext::add_provider_for_screen(&screen, &style, 900);
        Ok(Self { display, window, list, style, paint: None, faces: HashMap::new() })
    }

    fn draw(&mut self, scene: &Scene) {
        if self.paint.as_ref() != Some(&scene.paint) {
            if let Err(error) = self.style.load_from_data(sheet(&scene.paint).as_bytes()) {
                tracing::warn!("цвета оверлея: {error}");
            }
            self.paint = Some(scene.paint.clone());
        }
        for old in self.list.children() {
            self.list.remove(&old);
        }
        let right = matches!(scene.corner, Corner::TopRight | Corner::BottomRight);
        let side = if right { gtk::Align::End } else { gtk::Align::Start };
        for row in &scene.rows {
            let line = self.row(row, &scene.paint);
            line.set_halign(side);
            self.list.add(&line);
        }
        if scene.more > 0 {
            let more = gtk::Label::new(Some(&format!("+{}", scene.more)));
            more.style_context().add_class("row");
            more.set_halign(side);
            self.list.add(&more);
        }
        self.list.show_all();
        self.place(scene.corner);
        self.window.show();
        // Полноэкранная игра могла подняться выше.
        if let Some(surface) = self.window.window() {
            surface.raise();
        }
    }

    fn place(&self, corner: Corner) {
        let monitor = self.display.primary_monitor().or_else(|| self.display.monitor(0));
        let Some(screen) = monitor.map(|monitor| monitor.geometry()) else { return };
        let (_, size) = self.list.preferred_size();
        let (width, height) = (size.width.max(1), size.height.max(1));
        self.window.resize(width, height);
        let (mut x, mut y) = (screen.x() + EDGE, screen.y() + EDGE);
        if matches!(corner, Corner::TopRight | Corner::BottomRight) {
            x = screen.x() + screen.width() - width - EDGE;
        }
        if matches!(corner, Corner::BottomLeft | Corner::BottomRight) {
            y = screen.y() + screen.height() - height - EDGE;
        }
        self.window.move_(x, y);
    }

    fn row(&mut self, row: &Row, paint: &Paint) -> gtk::Box {
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        line.style_context().add_class("row");
        if row.speaking {
            line.style_context().add_class("speaking");
        }
        let face = match self.face(row) {
            Some(picture) => round(&picture).upcast::<gtk::Widget>(),
            None => {
                let letter = gtk::Label::new(Some(&row.letter));
                letter.style_context().add_class(&format!("t{}", row.tint));
                letter.set_size_request(FACE, FACE);
                letter.upcast()
            }
        };
        let circle = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        circle.style_context().add_class("face");
        circle.set_valign(gtk::Align::Center);
        circle.add(&face);
        line.add(&circle);
        let name = gtk::Label::new(Some(&row.name));
        name.set_ellipsize(gtk::pango::EllipsizeMode::End);
        name.set_max_width_chars(18);
        line.add(&name);
        if row.muted {
            line.add(&muted(&paint.icon));
        }
        if row.live {
            let live = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            live.style_context().add_class("live");
            live.set_valign(gtk::Align::Center);
            line.add(&live);
        }
        line
    }

    fn face(&mut self, row: &Row) -> Option<gdk_pixbuf::Pixbuf> {
        let key = format!("{}/{}/{}", row.base, row.id, row.face?);
        let read = || {
            let data = App::get()?.core.face(&row.base, &row.id).ok()?;
            let loader = gdk_pixbuf::PixbufLoader::new();
            // Закрыть его нужно в любом случае, иначе он ругается в журнал.
            let read = loader.write(&data);
            loader.close().and(read).ok()?;
            let picture = loader.pixbuf()?;
            // С запасом для экранов, где точка — это несколько точек.
            picture.scale_simple(FACE * 2, FACE * 2, gdk_pixbuf::InterpType::Bilinear)
        };
        self.faces.entry(key).or_insert_with(read).clone()
    }
}

fn round(picture: &gdk_pixbuf::Pixbuf) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.set_size_request(FACE, FACE);
    let picture = picture.clone();
    area.connect_draw(move |_, pen| {
        let half = f64::from(FACE) / 2.0;
        pen.arc(half, half, half, 0.0, TAU);
        pen.clip();
        pen.scale(0.5, 0.5);
        pen.set_source_pixbuf(&picture, 0.0, 0.0);
        let _ = pen.paint();
        gtk::glib::Propagation::Proceed
    });
    area
}

/// Перечёркнутый микрофон.
fn muted(color: &str) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.set_size_request(14, 16);
    let color = gdk::RGBA::parse(color).unwrap_or(gdk::RGBA::WHITE);
    area.connect_draw(move |area, pen| {
        pen.translate(0.0, f64::from(area.allocated_height() - 16) / 2.0);
        pen.set_source_rgba(color.red(), color.green(), color.blue(), 1.0);
        pen.set_line_width(1.6);
        pen.set_line_cap(cairo::LineCap::Round);
        pen.arc(7.0, 4.5, 2.2, PI, TAU);
        pen.arc(7.0, 7.0, 2.2, 0.0, PI);
        pen.close_path();
        let _ = pen.fill();
        pen.arc(7.0, 7.0, 4.6, 0.0, PI);
        pen.move_to(7.0, 11.6);
        pen.line_to(7.0, 14.0);
        pen.move_to(1.5, 1.5);
        pen.line_to(12.5, 14.0);
        let _ = pen.stroke();
        gtk::glib::Propagation::Proceed
    });
    area
}

fn sheet(paint: &Paint) -> String {
    let Paint { back, text, ring, letter, faces, .. } = paint;
    // Тема системы красит окна сама, и всё это приходится снимать.
    let mut sheet = format!(
        "#p2call-overlay, #p2call-overlay box {{ background: none; }}
         #p2call-overlay .row {{ background: alpha({back}, 0.72); color: {text}; border-radius: 19px;
           padding: 4px 12px 4px 4px; font-size: 14px; font-weight: 600; min-height: 30px; }}
         #p2call-overlay label.row {{ padding-left: 12px; }}
         #p2call-overlay .face {{ border: 2px solid transparent; border-radius: 99px; }}
         #p2call-overlay .speaking .face {{ border-color: {ring}; }}
         #p2call-overlay .face label {{ color: {letter}; border-radius: 99px; font-size: 12px; }}
         #p2call-overlay .live {{ background: {ring}; border-radius: 99px; min-width: 8px; min-height: 8px; }}"
    );
    for (index, face) in faces.iter().enumerate() {
        let _ = write!(sheet, "\n#p2call-overlay .t{index} {{ background: {face}; }}");
    }
    sheet
}
