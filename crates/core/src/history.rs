//! Отмена и повтор по снимкам состояния.

use std::collections::VecDeque;

pub struct History<T> {
    limit: usize,
    past: VecDeque<T>,
    future: Vec<T>,
}

impl<T> History<T> {
    pub fn new(limit: usize) -> Self {
        History { limit, past: VecDeque::new(), future: Vec::new() }
    }

    /// Запоминает состояние перед правкой.
    pub fn push(&mut self, state: T) {
        self.future.clear();
        self.past.push_back(state);
        if self.past.len() > self.limit {
            self.past.pop_front();
        }
    }

    pub fn undo(&mut self, current: T) -> Option<T> {
        let state = self.past.pop_back()?;
        self.future.push(current);
        Some(state)
    }

    pub fn redo(&mut self, current: T) -> Option<T> {
        let state = self.future.pop()?;
        self.past.push_back(current);
        Some(state)
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut T> {
        self.past.iter_mut().chain(&mut self.future)
    }

    pub fn clear(&mut self) {
        self.past.clear();
        self.future.clear();
    }
}
