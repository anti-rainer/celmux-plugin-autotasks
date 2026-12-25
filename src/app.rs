// Copyright (c) 2026 anti-rainer
// SPDX-License-Identifier: MIT

//! Process state shared by the HTTP handlers and the scheduler.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use crate::celmux::Client;
use crate::config::Config;
use crate::store::{EsimRecord, Store, Task};

#[derive(Clone, Debug)]
pub struct Settings {
    pub port: u16,
    pub prepare_timeout_seconds: u64,
}

#[derive(Default)]
pub struct State {
    pub tasks: Vec<Task>,
    pub esims: Vec<EsimRecord>,
}

pub struct App {
    pub config: Config,
    pub client: Arc<Client>,
    store: Store,
    state: Mutex<State>,
    settings: RwLock<Settings>,
    running: Mutex<BTreeSet<String>>,
}

impl App {
    pub fn new(config: Config, client: Arc<Client>, directory: &Path) -> Self {
        let store = Store::new(directory);
        let state = State {
            tasks: store.load_tasks(),
            esims: store.load_esims(),
        };
        let settings = Settings {
            port: config.port,
            prepare_timeout_seconds: config.prepare_timeout_seconds,
        };
        Self {
            config,
            client,
            store,
            state: Mutex::new(state),
            settings: RwLock::new(settings),
            running: Mutex::new(BTreeSet::new()),
        }
    }

    pub fn tasks_snapshot(&self) -> Vec<Task> {
        self.state
            .lock()
            .map(|state| state.tasks.clone())
            .unwrap_or_default()
    }

    pub fn esims_snapshot(&self) -> Vec<EsimRecord> {
        self.state
            .lock()
            .map(|state| state.esims.clone())
            .unwrap_or_default()
    }

    pub fn settings(&self) -> Settings {
        self.settings
            .read()
            .map(|settings| settings.clone())
            .unwrap_or(Settings {
                port: self.config.port,
                prepare_timeout_seconds: self.config.prepare_timeout_seconds,
            })
    }

    pub fn set_settings(&self, settings: Settings) -> Result<(), String> {
        let mut current = self
            .settings
            .write()
            .map_err(|_| "设置状态锁定失败".to_owned())?;
        *current = settings;
        Ok(())
    }

    pub fn prepare_timeout(&self) -> Duration {
        Duration::from_secs(self.settings().prepare_timeout_seconds)
    }

    pub fn is_running(&self, id: &str) -> bool {
        self.running
            .lock()
            .map(|running| running.contains(id))
            .unwrap_or(false)
    }

    pub fn try_mark_running(&self, id: &str) -> bool {
        self.running
            .lock()
            .map(|mut running| running.insert(id.to_owned()))
            .unwrap_or(false)
    }

    pub fn clear_running(&self, id: &str) {
        if let Ok(mut running) = self.running.lock() {
            running.remove(id);
        }
    }

    pub fn update_tasks<T>(
        &self,
        update: impl FnOnce(&mut Vec<Task>) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| "任务状态锁定失败".to_owned())?;
        let previous = state.tasks.clone();
        match update(&mut state.tasks) {
            Ok(value) => {
                if let Err(error) = self.store.save_tasks(&state.tasks) {
                    state.tasks = previous;
                    return Err(format!("任务写入失败: {error}"));
                }
                Ok(value)
            }
            Err(error) => {
                state.tasks = previous;
                Err(error)
            }
        }
    }

    pub fn update_esims<T>(
        &self,
        update: impl FnOnce(&mut Vec<EsimRecord>) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| "eSIM 档案状态锁定失败".to_owned())?;
        let previous = state.esims.clone();
        match update(&mut state.esims) {
            Ok(value) => {
                if let Err(error) = self.store.save_esims(&state.esims) {
                    state.esims = previous;
                    return Err(format!("eSIM 档案写入失败: {error}"));
                }
                Ok(value)
            }
            Err(error) => {
                state.esims = previous;
                Err(error)
            }
        }
    }
}
