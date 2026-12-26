//! O estado do programa. Uma thread só cuida de tudo, mas o Windows chama a
//! janela de volta no meio de muitas funções: quem usa o estado o devolve antes
//! de mandar mensagem a um controle. Se a regra falhar, `try_with` não encontra
//! o estado livre e a mensagem segue sem ele, em vez de derrubar o programa.

use core::cell::{RefCell, UnsafeCell};
use core::sync::atomic::{AtomicU32, Ordering};

/// Os testes, ao contrário do programa, usam várias threads: cada uma espera a vez.
#[cfg(test)]
type Turn = std::sync::Mutex<()>;

pub struct Global<T>(RefCell<T>, #[cfg(test)] Turn);

unsafe impl<T> Sync for Global<T> {}

impl<T> Global<T> {
    pub const fn new(value: T) -> Self {
        Self(RefCell::new(value), #[cfg(test)] Turn::new(()))
    }
    pub fn with<R>(&self, work: impl FnOnce(&mut T) -> R) -> R {
        #[cfg(test)]
        let _turn = self.1.lock().unwrap_or_else(|e| e.into_inner());
        work(&mut self.0.borrow_mut())
    }
    pub fn try_with<R>(&self, work: impl FnOnce(&mut T) -> R) -> Option<R> {
        #[cfg(test)]
        let _turn = self.1.try_lock();
        #[cfg(test)]
        if _turn.is_err() {
            return None;
        }
        self.0.try_borrow_mut().ok().map(|mut value| work(&mut value))
    }
    pub fn set(&self, value: T) {
        #[cfg(test)]
        let _turn = self.1.lock().unwrap_or_else(|e| e.into_inner());
        *self.0.borrow_mut() = value;
    }
}

/// Um valor de duas linhas de execução: quem chega depois espera a vez. O trabalho tem de ser
/// curto e nunca pedir o mesmo valor de novo.
pub struct Shared<T>(AtomicU32, UnsafeCell<T>);

unsafe impl<T> Sync for Shared<T> {}

impl<T> Shared<T> {
    pub const fn new(value: T) -> Self {
        Self(AtomicU32::new(0), UnsafeCell::new(value))
    }
    pub fn with<R>(&self, work: impl FnOnce(&mut T) -> R) -> R {
        while self.0.swap(1, Ordering::Acquire) != 0 {
            unsafe { crate::win::Sleep(1) };
        }
        let result = work(unsafe { &mut *self.1.get() });
        self.0.store(0, Ordering::Release);
        result
    }
}
