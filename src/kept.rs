//! Uma leitura que não pode ser feita na thread da tela e que vários lugares querem: feita
//! numa thread à parte só quando alguém olha, e guardada por alguns segundos para todos.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct Inside<T> {
    found: Option<Arc<T>>,
    at: Option<Instant>,
    reading: bool,
}

pub struct Kept<T: 'static> {
    inside: Mutex<Inside<T>>,
    every: Duration,
    read: fn() -> T,
}

impl<T: Send + Sync + 'static> Kept<T> {
    pub const fn new(every: Duration, read: fn() -> T) -> Self {
        Self { inside: Mutex::new(Inside { found: None, at: None, reading: false }), every, read }
    }

    /// O que se sabe agora; `None` até a primeira leitura chegar. Se envelheceu, outra começa.
    pub fn get(&'static self) -> Option<Arc<T>> {
        let mut inside = self.inside.lock().unwrap_or_else(|poison| poison.into_inner());
        if !inside.reading && inside.at.is_none_or(|at| at.elapsed() >= self.every) {
            inside.reading = std::thread::Builder::new().spawn(|| self.keep((self.read)())).is_ok();
        }
        inside.found.clone()
    }

    /// O mesmo, para quem já está noutra thread e pode esperar.
    pub fn wait(&'static self) -> Arc<T> {
        let fresh = {
            let inside = self.inside.lock().unwrap_or_else(|poison| poison.into_inner());
            inside.found.clone().filter(|_| inside.at.is_some_and(|at| at.elapsed() < self.every))
        };
        fresh.unwrap_or_else(|| self.keep((self.read)()))
    }

    fn keep(&self, found: T) -> Arc<T> {
        let found = Arc::new(found);
        let mut inside = self.inside.lock().unwrap_or_else(|poison| poison.into_inner());
        *inside = Inside { found: Some(found.clone()), at: Some(Instant::now()), reading: false };
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chega_depois_e_fica() {
        static NUMBER: Kept<u32> = Kept::new(Duration::from_secs(600), || 7);
        let found = (0..200).find_map(|_| {
            std::thread::sleep(Duration::from_millis(10));
            NUMBER.get()
        });
        assert_eq!(found.as_deref(), Some(&7));
        assert!(Arc::ptr_eq(&NUMBER.wait(), &NUMBER.get().unwrap()));
    }
}
