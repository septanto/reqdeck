//! Full-UI click-through tests over a headless eframe harness. Loopback servers
//! only; folder flows use the same context menus as a mouse user.

mod cards;
mod code_editor;
mod curl;
mod explorer;
mod modals;
mod pins;
mod response;
mod scripts;

use super::*;
use eframe::egui;
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use reqdeck_core::test_support::TestServer;
use std::fs;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::Duration;

fn write_file(root: &Path, relative: &str, text: &str) {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn workspace(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (relative, text) in files {
        write_file(dir.path(), relative, text);
    }
    dir
}

fn harness(root: &Path) -> Harness<'static, ReqDeckApp> {
    let root = root.to_path_buf();
    let mut harness = Harness::builder()
        .with_size([1000.0, 700.0])
        .with_max_steps(60)
        .build_eframe(move |cc| {
            let mut app = ReqDeckApp::new(Some(root));
            app.init_context(&cc.egui_ctx);
            app
        });
    harness.run_steps(3);
    harness
}

/// Click the widget labelled `label`. A button wins over plain text with the same label (the
/// response `Headers` tab and the `Headers` section of a card).
fn click(h: &mut Harness<'_, ReqDeckApp>, label: &str) {
    let buttons: Vec<_> = h
        .query_all_by_label(label)
        .filter(|node| node.accesskit_node().role() == Role::Button)
        .collect();
    match buttons.as_slice() {
        [button] => button.click(),
        _ => h.get_by_label(label).click(),
    }
    drop(buttons);
    h.run_steps(3);
}

fn key_press(h: &mut Harness<'_, ReqDeckApp>, key: egui::Key, modifiers: egui::Modifiers) {
    h.event(egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    });
    h.run_steps(2);
}

fn cmd_mod() -> egui::Modifiers {
    egui::Modifiers {
        command: true,
        ctrl: true,
        ..Default::default()
    }
}

/// Open the menu behind the `menu` button and click `item` in it.
fn click_in_menu(h: &mut Harness<'_, ReqDeckApp>, menu: &str, item: &str) {
    click(h, menu);
    popup_item(h, item);
}

/// Whether the menu behind the `menu` button lists `item` as enabled. Leaves the menu closed.
fn menu_item_enabled(h: &mut Harness<'_, ReqDeckApp>, menu: &str, item: &str) -> bool {
    click(h, menu);
    let enabled = h
        .query_by_label(item)
        .is_some_and(|node| !node.accesskit_node().is_disabled());
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    enabled
}

const EDITOR_MENU: &str = "More editor actions";
const CARDS_MENU: &str = "More request actions";
const RESPONSE_MENU: &str = "Response options";
const FILES_MENU: &str = "File actions";

/// Context-menu items share labels with the toolbar buttons above the panels.
/// The popup opens near the click point, so keep only matches below the toolbar.
fn popup_item(h: &mut Harness<'_, ReqDeckApp>, label: &str) {
    // Toolbar buttons share labels with menu items and are painted first, so the
    // popup entries come later in the accesskit tree. The popup also opens below
    // the toolbar; keep the lowest entry as the menu item.
    let matches: Vec<_> = h.get_all_by_label(label).collect();
    let item = *matches
        .iter()
        .max_by_key(|node| node.rect().min.y.to_bits())
        .expect("popup item should exist");
    let duplicates = matches
        .iter()
        .filter(|node| node.rect().min.y == item.rect().min.y)
        .count();
    assert_eq!(duplicates, 1, "{item:?} matched twice");
    item.click();
    h.run_steps(4);
}

fn type_into_focused_editor(h: &mut Harness<'_, ReqDeckApp>, text: &str) {
    h.get_by_role(Role::MultilineTextInput).click();
    h.run_steps(2);
    h.event(egui::Event::Text(text.into()));
    h.run_steps(2);
}

fn wait_for_import_load(h: &mut Harness<'_, ReqDeckApp>) {
    for _ in 0..600 {
        if h.state()
            .import_dialog()
            .is_none_or(|dialog| !dialog.is_loading())
        {
            h.run_steps(2);
            return;
        }
        h.step();
        std::thread::sleep(Duration::from_millis(8));
    }
    panic!("OpenAPI import loader never finished");
}

fn wait_for_response(h: &mut Harness<'_, ReqDeckApp>) {
    for _ in 0..600 {
        if !h.state().session.is_sending() {
            h.run_steps(2);
            if !h.state().session.response.is_decoding_image() {
                return;
            }
        }
        h.step();
        std::thread::sleep(Duration::from_millis(8));
    }
    panic!("request never finished");
}

/// Loopback server that replies once after `delay`, so a request is still in flight
/// while the test navigates or switches context. Join the handle after the request
/// resolves.
fn slow_server(
    delay: Duration,
    content_type: &'static str,
    body: &'static str,
) -> (String, std::thread::JoinHandle<()>) {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let handle = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                break;
            }
        }
        std::thread::sleep(delay);
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let mut stream = stream;
        stream.write_all(reply.as_bytes()).unwrap();
    });
    (url, handle)
}

fn context_menu(h: &mut Harness<'_, ReqDeckApp>, target: &str, item: &str) {
    let matches: Vec<_> = h.get_all_by_label(target).collect();
    let node = *matches
        .iter()
        .min_by_key(|node| node.rect().min.x.to_bits())
        .expect("context menu target should exist");
    node.click_secondary();
    h.run_steps(4);
    popup_item(h, item);
}

fn harness_with_state(
    root: Option<&Path>,
    state_path: Option<&Path>,
) -> Harness<'static, ReqDeckApp> {
    let root = root.map(Path::to_path_buf);
    let state_path = state_path.map(Path::to_path_buf);
    let mut harness = Harness::builder()
        .with_size([1000.0, 700.0])
        .with_max_steps(60)
        .build_eframe(move |cc| {
            let mut app = ReqDeckApp::new_with_state_path(root, state_path);
            app.init_context(&cc.egui_ctx);
            app
        });
    harness.run_steps(3);
    harness
}

fn click_leftmost(h: &mut Harness<'_, ReqDeckApp>, label: &str) {
    let matches: Vec<_> = h.get_all_by_label(label).collect();
    let item = *matches
        .iter()
        .min_by_key(|node| node.rect().min.x.to_bits())
        .expect("leftmost matching item should exist");
    item.click();
    h.run_steps(3);
}

/// Single-line text inputs inside the central editor/cards pane (excluding the left sidebar search
/// input), sorted top-to-bottom then left-to-right.
fn editor_text_inputs<'a>(h: &'a Harness<'_, ReqDeckApp>) -> Vec<egui_kittest::Node<'a>> {
    let sidebar_right = h
        .query_by_label(FILES_MENU)
        .map_or(0.0, |node| node.rect().max.x);
    let mut inputs: Vec<_> = h
        .query_all_by_role(Role::TextInput)
        .filter(|node| node.rect().min.x > sidebar_right)
        .collect();
    inputs.sort_by(|a, b| {
        a.rect()
            .min
            .y
            .total_cmp(&b.rect().min.y)
            .then_with(|| a.rect().min.x.total_cmp(&b.rect().min.x))
    });
    inputs
}
