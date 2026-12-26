//! O COM fica de pé do começo ao fim do programa.
//!
//! O Windows descarrega as bibliotecas do COM quando a última linha de execução que o iniciou o
//! encerra, mesmo com outra ainda dentro delas: a da janela, por exemplo, à espera do ícone de um
//! arquivo, que não avisa que as usa. Com alguém a segurá-lo, as que entram e saem não levam nada
//! embora.

use std::sync::mpsc::channel;

use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, COINIT_MULTITHREADED, CoInitializeEx};

/// Chamada uma vez, pela linha de execução da janela, antes de as outras começarem.
pub fn hold() {
    // O da janela, como os ícones e as pastas do Windows pedem. Nunca é encerrado.
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
    // O de todas as outras: vale até para quem usa o COM sem o iniciar.
    let (ready, held) = channel();
    let holder = std::thread::Builder::new().name("com".into()).stack_size(64 << 10).spawn(move || {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let _ = ready.send(());
        loop {
            std::thread::park();
        }
    });
    if holder.is_ok() {
        let _ = held.recv();
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};

    /// Seguro por uma, o COM serve a qualquer linha de execução, mesmo a que não o iniciou.
    #[test]
    fn vale_para_todas() {
        let works = std::thread::spawn(|| {
            super::hold();
            std::thread::spawn(|| unsafe { CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER) }.is_ok()).join()
        });
        assert!(works.join().unwrap().unwrap());
    }
}
