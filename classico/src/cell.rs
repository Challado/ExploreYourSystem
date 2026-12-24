//! O estado do programa. Uma thread só cuida de tudo, mas o Windows chama a
//! janela de volta no meio de muitas funções: quem usa o estado o devolve antes
//! de mandar mensagem a um controle. Se a regra falhar, `try_with` não encontra
//! o estado livre e a mensagem segue sem ele, em vez de derrubar o programa.

use core::cell::RefCell;

pub struct Global<T>(RefCell<T>);

unsafe impl<T> Sync for Global<T> {}

impl<T> Global<T> {
    pub const fn new(value: T) -> Self {
        Self(RefCell::new(value))
    }
    pub fn with<R>(&self, work: impl FnOnce(&mut T) -> R) -> R {
        work(&mut self.0.borrow_mut())
    }
    pub fn try_with<R>(&self, work: impl FnOnce(&mut T) -> R) -> Option<R> {
        self.0.try_borrow_mut().ok().map(|mut value| work(&mut value))
    }
    pub fn set(&self, value: T) {
        *self.0.borrow_mut() = value;
    }
}
