//! Uma conexão cifrada (TLS) sobre outra comum, pelo próprio Windows (Schannel): é o que falta ao
//! MQTT para falar com servidores fora de casa. O certificado é conferido pelo Windows.

use std::ffi::c_void;
use std::io::{Error, ErrorKind, Read, Write};
use std::net::TcpStream;

use windows::Win32::Foundation::{SEC_E_INCOMPLETE_MESSAGE, SEC_E_OK, SEC_I_CONTEXT_EXPIRED, SEC_I_CONTINUE_NEEDED, SEC_I_INCOMPLETE_CREDENTIALS, SEC_I_RENEGOTIATE};
use windows::Win32::Security::Authentication::Identity::*;
use windows::Win32::Security::Credentials::SecHandle;
use windows::core::{HRESULT, w};

use crate::ui::wide;

const ASKED: ISC_REQ_FLAGS = ISC_REQ_FLAGS(ISC_REQ_SEQUENCE_DETECT.0 | ISC_REQ_REPLAY_DETECT.0 | ISC_REQ_CONFIDENTIALITY.0 | ISC_REQ_ALLOCATE_MEMORY.0 | ISC_REQ_STREAM.0 | ISC_REQ_EXTENDED_ERROR.0);
/// Mais do que isto à espera do resto de uma mensagem não é TLS (cada uma tem até 16 KB).
const MOST: usize = 1 << 18;

pub struct Secure {
    stream: TcpStream,
    credentials: SecHandle,
    context: SecHandle,
    sizes: SecPkgContext_StreamSizes,
    /// O que chegou e ainda não foi decifrado.
    raw: Vec<u8>,
    /// O que já foi decifrado e ninguém leu.
    plain: Vec<u8>,
    ended: bool,
}

// SAFETY: os identificadores são da biblioteca do Windows e usados por uma thread de cada vez.
unsafe impl Send for Secure {}

fn failed(code: HRESULT) -> Error {
    const UNTRUSTED: [u32; 5] = [0x8009_0325, 0x8009_0322, 0x8009_0328, 0x800B_0109, 0x8009_0327];
    if UNTRUSTED.contains(&(code.0 as u32)) { Error::new(ErrorKind::InvalidData, super::BAD_CERTIFICATE) } else { Error::new(ErrorKind::InvalidData, format!("a conexão segura não foi aceita ({})", code.message().trim())) }
}

fn piece(kind: u32, data: &mut [u8]) -> SecBuffer {
    SecBuffer { cbBuffer: data.len() as u32, BufferType: kind, pvBuffer: data.as_mut_ptr() as *mut c_void }
}

fn empty(kind: u32) -> SecBuffer {
    SecBuffer { cbBuffer: 0, BufferType: kind, pvBuffer: std::ptr::null_mut() }
}

fn list(buffers: &mut [SecBuffer]) -> SecBufferDesc {
    SecBufferDesc { ulVersion: SECBUFFER_VERSION, cBuffers: buffers.len() as u32, pBuffers: buffers.as_mut_ptr() }
}

impl Secure {
    /// Combina a cifra com o servidor. `any`: aceita um certificado que o Windows não conhece (o
    /// que o próprio aparelho fez).
    pub fn connect(stream: TcpStream, host: &str, any: bool) -> std::io::Result<Self> {
        let flags = if any { SCH_CRED_MANUAL_CRED_VALIDATION } else { SCH_CRED_AUTO_CRED_VALIDATION };
        // TLS 1.2 pelo nome: o Windows 7 o tem, mas não o oferece sozinho. Do 10 em diante, o que ele escolher.
        let protocols = if crate::compat::build() >= 17763 { 0 } else { 0x0000_0800 | 0x0000_0200 };
        let mut wanted = SCHANNEL_CRED { dwVersion: SCHANNEL_CRED_VERSION, grbitEnabledProtocols: protocols, dwFlags: flags | SCH_CRED_NO_DEFAULT_CREDS, ..Default::default() };
        let mut credentials = SecHandle::default();
        unsafe { AcquireCredentialsHandleW(None, w!("Microsoft Unified Security Protocol Provider"), SECPKG_CRED_OUTBOUND, None, Some(&mut wanted as *mut _ as *const c_void), None, None, &mut credentials, None) }.map_err(|error| failed(error.code()))?;
        let mut secure = Self { stream, credentials, context: SecHandle::default(), sizes: Default::default(), raw: Vec::new(), plain: Vec::new(), ended: false };
        secure.agree(host)?;
        Ok(secure)
    }

    fn agree(&mut self, host: &str) -> std::io::Result<()> {
        let host = wide(host);
        let mut started = false;
        let mut wait = false;
        loop {
            if wait {
                self.receive()?;
            }
            let mut input = [piece(SECBUFFER_TOKEN, &mut self.raw), empty(SECBUFFER_EMPTY)];
            let input = list(&mut input);
            let mut output = [empty(SECBUFFER_TOKEN)];
            let mut output_list = list(&mut output);
            let (mut attributes, mut context) = (0u32, self.context);
            let code = unsafe {
                InitializeSecurityContextW(Some(&self.credentials), started.then_some(&self.context as *const _), Some(host.as_ptr()), ASKED, 0, 0, started.then_some(&input as *const _), 0, Some(&mut context), Some(&mut output_list), &mut attributes, None)
            };
            if !started || code == SEC_E_OK || code == SEC_I_CONTINUE_NEEDED {
                self.context = context;
            }
            // O que sobrou da entrada é da próxima mensagem.
            let extra = unsafe { std::slice::from_raw_parts(input.pBuffers, 2) }[1];
            let first = !started;
            started = true;
            if code == SEC_E_INCOMPLETE_MESSAGE {
                wait = true;
                continue;
            }
            let answer = &output[0];
            let sent = if answer.cbBuffer > 0 && !answer.pvBuffer.is_null() {
                // SAFETY: o Windows devolveu `cbBuffer` bytes nesta memória, que é liberada aqui.
                let token = unsafe { std::slice::from_raw_parts(answer.pvBuffer as *const u8, answer.cbBuffer as usize) }.to_vec();
                let _ = unsafe { FreeContextBuffer(answer.pvBuffer) };
                self.stream.write_all(&token)
            } else {
                Ok(())
            };
            if !first {
                let keep = if extra.BufferType == SECBUFFER_EXTRA { (extra.cbBuffer as usize).min(self.raw.len()) } else { 0 };
                self.raw.drain(..self.raw.len() - keep);
            }
            match code {
                SEC_E_OK => {
                    sent?;
                    return unsafe { QueryContextAttributesW(&self.context, SECPKG_ATTR_STREAM_SIZES, &mut self.sizes as *mut _ as *mut c_void) }.map_err(|error| failed(error.code()));
                }
                SEC_I_CONTINUE_NEEDED | SEC_I_INCOMPLETE_CREDENTIALS => {
                    sent?;
                    wait = self.raw.is_empty();
                }
                code => return Err(failed(code)),
            }
        }
    }

    /// Mais bytes da rede para `raw`.
    fn receive(&mut self) -> std::io::Result<()> {
        let mut buffer = [0u8; 8192];
        let length = self.stream.read(&mut buffer)?;
        if length == 0 {
            self.ended = true;
            return Err(ErrorKind::UnexpectedEof.into());
        }
        if self.raw.len() > MOST {
            return Err(ErrorKind::InvalidData.into());
        }
        self.raw.extend_from_slice(&buffer[..length]);
        Ok(())
    }

    /// Decifra uma mensagem inteira, se já chegou. `false`: falta um pedaço.
    fn decrypt(&mut self) -> std::io::Result<bool> {
        if self.raw.is_empty() {
            return Ok(false);
        }
        let mut buffers = [piece(SECBUFFER_DATA, &mut self.raw), empty(SECBUFFER_EMPTY), empty(SECBUFFER_EMPTY), empty(SECBUFFER_EMPTY)];
        let message = list(&mut buffers);
        let code = unsafe { DecryptMessage(&self.context, &message, 0, None) };
        if code == SEC_E_INCOMPLETE_MESSAGE {
            return Ok(false);
        }
        if code != SEC_E_OK && code != SEC_I_CONTEXT_EXPIRED && code != SEC_I_RENEGOTIATE {
            return Err(failed(code));
        }
        for buffer in &buffers {
            if buffer.BufferType == SECBUFFER_DATA && buffer.cbBuffer > 0 {
                // SAFETY: decifrado no lugar: aponta para dentro de `raw`.
                self.plain.extend_from_slice(unsafe { std::slice::from_raw_parts(buffer.pvBuffer as *const u8, buffer.cbBuffer as usize) });
            }
        }
        let keep = buffers.iter().find(|buffer| buffer.BufferType == SECBUFFER_EXTRA).map_or(0, |buffer| buffer.cbBuffer as usize).min(self.raw.len());
        self.raw.drain(..self.raw.len() - keep);
        if code == SEC_I_CONTEXT_EXPIRED {
            self.ended = true;
        }
        if code == SEC_I_RENEGOTIATE {
            // No TLS 1.3 é assim que chegam as mensagens de depois do aperto de mão.
            return Err(Error::new(ErrorKind::ConnectionReset, "a conexão segura precisa recomeçar"));
        }
        Ok(true)
    }
}

impl Read for Secure {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        while self.plain.is_empty() {
            if self.ended {
                return Ok(0);
            }
            if !self.decrypt()? {
                self.receive()?;
            }
        }
        let length = buffer.len().min(self.plain.len());
        buffer[..length].copy_from_slice(&self.plain[..length]);
        self.plain.drain(..length);
        Ok(length)
    }
}

impl Write for Secure {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        let (head, tail) = (self.sizes.cbHeader as usize, self.sizes.cbTrailer as usize);
        let length = data.len().min(self.sizes.cbMaximumMessage as usize);
        let mut message = vec![0u8; head + length + tail];
        message[head..head + length].copy_from_slice(&data[..length]);
        let (first, rest) = message.split_at_mut(head);
        let (middle, last) = rest.split_at_mut(length);
        let mut buffers = [piece(SECBUFFER_STREAM_HEADER, first), piece(SECBUFFER_DATA, middle), piece(SECBUFFER_STREAM_TRAILER, last), empty(SECBUFFER_EMPTY)];
        let code = unsafe { EncryptMessage(&self.context, 0, &list(&mut buffers), 0) };
        if code != SEC_E_OK {
            return Err(failed(code));
        }
        let total: usize = buffers.iter().map(|buffer| buffer.cbBuffer as usize).sum();
        message.truncate(total);
        self.stream.write_all(&message)?;
        Ok(length)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.stream.flush()
    }
}

impl Drop for Secure {
    fn drop(&mut self) {
        unsafe {
            if self.context != SecHandle::default() {
                let _ = DeleteSecurityContext(&self.context);
            }
            let _ = FreeCredentialsHandle(&self.credentials);
        }
    }
}
