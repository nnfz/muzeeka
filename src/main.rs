use std::borrow::Cow;

use gpui::App;

mod ui;

fn main() {
    gpui_platform::application()
        .with_http_client(std::sync::Arc::new(ui::http_client::UreqHttpClient))
        .run(|cx: &mut App| {
            let use_ui_font = load_ui_font(cx);
            ui::bind_keys(cx);
            ui::MainWindow::open(use_ui_font, cx);
            // After the window and keymap exist. GPUI keeps only the last inspector renderer.
            #[cfg(feature = "devtools")]
            gpui_devtools::init(cx);
        });
}

fn load_ui_font(cx: &App) -> bool {
    let font = Cow::Borrowed(include_bytes!("ui/src/fonts/GoogleSans.ttf").as_slice());
    match cx.text_system().add_fonts(vec![font]) {
        Ok(()) => true,
        Err(error) => {
            eprintln!("Google Sans was not loaded, using the system font: {error}");
            false
        }
    }
}
