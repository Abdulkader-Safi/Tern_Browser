//! `TERN_SNAPSHOTS=dir cargo run` saves a PNG of each screen, to compare with Figma.

use crate::{AppWindow, Settings};
use slint::{ComponentHandle, Model};
use std::{path::PathBuf, rc::Rc, time::Duration};

type Step = (String, Box<dyn Fn(&AppWindow)>);

pub fn run(window: &AppWindow, dir: PathBuf) {
    std::fs::create_dir_all(&dir).expect("cannot create the snapshot folder");
    let mut steps: Vec<Step> = Vec::new();
    for (i, page) in window.global::<Settings>().get_pages().iter().enumerate() {
        steps.push((
            format!("settings-{}", page.slug),
            Box::new(move |w| w.global::<Settings>().set_page(i as i32)),
        ));
    }
    next(window.as_weak(), Rc::new(steps), 0, dir);
}

fn next(weak: slint::Weak<AppWindow>, steps: Rc<Vec<Step>>, i: usize, dir: PathBuf) {
    let Some(window) = weak.upgrade() else { return };
    let Some((_, prepare)) = steps.get(i) else {
        let _ = slint::quit_event_loop();
        return;
    };
    prepare(&window);
    slint::Timer::single_shot(Duration::from_millis(350), move || {
        let name = &steps[i].0;
        match window.window().take_snapshot() {
            Ok(shot) => {
                let path = dir.join(format!("{name}.png"));
                if let Err(e) = image::save_buffer(&path, shot.as_bytes(), shot.width(), shot.height(), image::ColorType::Rgba8) {
                    eprintln!("{}: {e}", path.display());
                }
            }
            Err(e) => eprintln!("{name}: {e}"),
        }
        next(window.as_weak(), steps.clone(), i + 1, dir.clone());
    });
}
