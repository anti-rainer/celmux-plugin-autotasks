// Copyright (c) 2026 anti-rainer
// SPDX-License-Identifier: MIT

//! Process state shared by the HTTP handlers and the scheduler.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use crate::celmux::Client;
use crate::config::Config;
use crate::store::{RunRecord, Store, Task};

pub const MAX_HISTORY: usize = 200;

#[derive(Clone, Debug)]
pub struct Settings {
    pub port: u16,
    pub prepare_timeout_seconds: u64,
}

#[derive(Default)]
pub struct State {
    pub tasks: Vec<Task>,
    pub history: Vec<RunRecord>,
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
        let mut history = store.load_history();
        history.truncate(MAX_HISTORY);
        let state = State {
            tasks: store.load_tasks(),
            history,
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

    pub fn history_snapshot(&self) -> Vec<RunRecord> {
        self.state
            .lock()
            .map(|state| state.history.clone())
            .unwrap_or_default()
    }

    pub fn record_run(&self, record: RunRecord) -> Result<(), String> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| "执行记录状态锁定失败".to_owned())?;
        let previous = state.history.clone();
        state.history.insert(0, record);
        state.history.truncate(MAX_HISTORY);
        if let Err(error) = self.store.save_history(&state.history) {
            state.history = previous;
            return Err(format!("执行记录写入失败: {error}"));
        }
        Ok(())
    }

    pub fn clear_history(&self) -> Result<(), String> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| "执行记录状态锁定失败".to_owned())?;
        let previous = state.history.clone();
        state.history.clear();
        if let Err(error) = self.store.save_history(&state.history) {
            state.history = previous;
            return Err(format!("执行记录写入失败: {error}"));
        }
        Ok(())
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
}
