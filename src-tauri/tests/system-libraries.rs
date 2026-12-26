//! GTK должен работать со своими системными библиотеками, а не с копиями из библиотеки звонков:
//! из-за такой подмены программа падала при открытии любого окна выбора файла.
//!
//! GTK разрешает создавать окна только в главном потоке, поэтому обвязки тестов здесь нет.

#[cfg(not(target_os = "linux"))]
fn main() {}

#[cfg(target_os = "linux")]
fn main() {
    use gtk::prelude::*;

    // Без этого компоновщик выбросил бы программу, и проверять было бы нечего.
    std::hint::black_box(p2call_lib::run as fn());

    let me = std::env::current_exe().unwrap();
    let shown = std::process::Command::new("nm")
        .args(["--dynamic", "--defined-only", "--format=posix"])
        .arg(me)
        .output()
        .unwrap();
    assert!(shown.status.success(), "nm не сработал");
    let shown = String::from_utf8(shown.stdout).unwrap();
    let replaced: Vec<_> = shown
        .lines()
        .filter_map(|line| line.split(' ').next())
        .filter(|name| {
            let system = ["g_", "gtk_", "gdk_", "xcb_", "gbm_", "drm", "wl_", "XOpen", "cairo_"];
            system.iter().any(|prefix| name.starts_with(prefix))
        })
        .collect();
    assert!(replaced.is_empty(), "подменяют системные: {replaced:?}");

    if gtk::init().is_err() {
        println!("экрана нет: окно выбора файла не проверено");
        return;
    }
    let chooser = gtk::FileChooserWidget::new(gtk::FileChooserAction::Open);
    assert!(chooser.action() == gtk::FileChooserAction::Open);
    println!("окно выбора файла открывается");
}
