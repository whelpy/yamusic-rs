//! Колесо волн под плашкой трека. Данные качаются в фоне, состояние живёт в UI-потоке.

use crate::blob::{self, Blobs};
use crate::covers::Images;
use crate::{App, WheelCard};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use yamusic_core::api::{self, Api, WheelItem, WAVE};
use yamusic_core::config::log;
use yamusic_core::player::Source;

struct Home {
    ui: slint::Weak<App>,
    api: Arc<Api>,
    images: Images,
    blobs: Blobs,
    wheel: Vec<WheelItem>,
    /// Для какой волны загружено колесо; None — ещё не грузили.
    wheel_seeds: Option<Vec<String>>,
}

thread_local! {
    static HOME: RefCell<Option<Home>> = const { RefCell::new(None) };
}

fn with_home<R>(f: impl FnOnce(&mut Home) -> R) -> Option<R> {
    HOME.with(|h| h.borrow_mut().as_mut().map(f))
}

/// Сиды контекста колеса: по ним сервер добавляет «Назад к привычному» и «Встряхнуть».
fn wheel_seeds(source: &Source) -> Vec<String> {
    match source {
        Source::Wave => vec![WAVE.to_string()],
        Source::Seed { station, .. } => vec![station.clone()],
        Source::List { .. } => Vec::new(),
    }
}

/// Вошли в аккаунт: загрузить колесо обычной «Моей волны».
pub fn start(ui: &App, api: Arc<Api>, images: Images) {
    HOME.with(|h| {
        *h.borrow_mut() = Some(Home {
            ui: ui.as_weak(),
            api,
            images,
            blobs: Blobs::default(),
            wheel: Vec::new(),
            wheel_seeds: None,
        });
    });
    sync_wheel(&Source::Wave);
}

/// Колесо зависит от играющей волны: сменилась волна — спросить его заново.
pub fn sync_wheel(source: &Source) {
    with_home(|h| h.sync_wheel(source));
}

/// Карточка колеса по номеру.
pub fn wheel_item(i: usize) -> Option<WheelItem> {
    with_home(|h| h.wheel.get(i).cloned()).flatten()
}

impl Home {
    fn sync_wheel(&mut self, source: &Source) {
        let seeds = wheel_seeds(source);
        if self.wheel_seeds.as_ref() == Some(&seeds) {
            return;
        }
        self.wheel_seeds = Some(seeds.clone());
        let api = self.api.clone();
        std::thread::spawn(move || {
            let wheel = api.wheel(&seeds);
            let _ = slint::invoke_from_event_loop(move || match wheel {
                Ok(items) => {
                    with_home(|h| {
                        if h.wheel_seeds.as_ref() == Some(&seeds) {
                            h.set_wheel(items);
                        }
                    });
                }
                Err(e) => log(format!("колесо: {e}")),
            });
        });
    }

    fn set_wheel(&mut self, items: Vec<WheelItem>) {
        let Some(ui) = self.ui.upgrade() else { return };
        let first = self.wheel.is_empty();
        let rows: Vec<WheelCard> = items
            .iter()
            .map(|w| WheelCard {
                name: w.name.clone().into(),
                description: w.description.clone().into(),
                cover: Default::default(),
                round: w.round,
                blob: self.blobs.get(blob::tint(w.color)),
            })
            .collect();
        let model = Rc::new(VecModel::from(rows));
        let px = (64.0 * ui.window().scale_factor()).round() as u32;
        for (i, w) in items.iter().enumerate() {
            let Some(uri) = &w.cover else { continue };
            let m = model.clone();
            self.images.get(&api::pic(uri, px), px, move |img| {
                if let Some(mut row) = m.row_data(i) {
                    row.cover = img.clone();
                    m.set_row_data(i, row);
                }
            });
        }
        ui.set_wheel(ModelRc::from(model));
        // У оригинала по центру вторая карточка, первая выглядывает слева.
        if first && items.len() > 1 {
            ui.set_wheel_offset(ui.get_wheel_home());
        }
        self.wheel = items;
    }
}
