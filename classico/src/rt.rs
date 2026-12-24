//! O que o compilador espera encontrar pronto e que, sem a biblioteca do C,
//! é preciso trazer: cópia de memória, divisão de 64 bits, a pilha e o alocador.
//! Só instruções do 486.

use core::alloc::{GlobalAlloc, Layout};
use core::arch::{asm, naked_asm};

use crate::win::{ExitProcess, GetProcessHeap, HeapAlloc, HeapFree, HeapReAlloc, MessageBoxA};

struct Heap;

// O heap do Windows 95 alinha em 8 ou 4: nada aqui pede mais que isso.
unsafe impl GlobalAlloc for Heap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        unsafe { HeapAlloc(GetProcessHeap(), 0, layout.size().max(1)) }
    }
    unsafe fn dealloc(&self, block: *mut u8, _: Layout) {
        unsafe { HeapFree(GetProcessHeap(), 0, block) };
    }
    unsafe fn realloc(&self, block: *mut u8, _: Layout, size: usize) -> *mut u8 {
        unsafe { HeapReAlloc(GetProcessHeap(), 0, block, size.max(1)) }
    }
}

#[global_allocator]
static HEAP: Heap = Heap;

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    // Sem usar o alocador nem o estado, que podem ser a causa: só o arquivo e a
    // linha, para quem for relatar o defeito.
    let mut text = [0u8; 160];
    if let Some(place) = info.location() {
        let mut digits = [0u8; 10];
        let (mut line, mut at) = (place.line(), digits.len());
        while line > 0 && at > 0 {
            at -= 1;
            digits[at] = b'0' + (line % 10) as u8;
            line /= 10;
        }
        let parts = b"Explore your System: ".iter().chain(place.file().as_bytes()).chain(b":").chain(&digits[at..]);
        text[..159].iter_mut().zip(parts).for_each(|(to, from)| *to = *from);
    }
    unsafe {
        MessageBoxA(0, text.as_ptr() as *const u16, core::ptr::null(), 0x10);
        ExitProcess(3)
    }
}

/// O compilador procura este nome quando há número com vírgula.
#[unsafe(no_mangle)]
static _fltused: i32 = 0;

// As duas cópias não deixam a escolha dos registradores ao compilador: ele pode
// dar ESI, que a própria cópia usa.
#[unsafe(no_mangle)]
#[unsafe(naked)]
unsafe extern "C" fn memcpy(to: *mut u8, from: *const u8, n: usize) -> *mut u8 {
    naked_asm!(
        "push esi",
        "push edi",
        "mov edi, [esp + 12]",
        "mov esi, [esp + 16]",
        "mov ecx, [esp + 20]",
        "mov eax, edi",
        "mov edx, ecx",
        "shr ecx, 2",
        "rep movsd",
        "mov ecx, edx",
        "and ecx, 3",
        "rep movsb",
        "pop edi",
        "pop esi",
        "ret",
    )
}

/// Com o destino mais adiante e sobreposto, copia de trás para a frente.
#[unsafe(no_mangle)]
#[unsafe(naked)]
unsafe extern "C" fn memmove(to: *mut u8, from: *const u8, n: usize) -> *mut u8 {
    naked_asm!(
        "push esi",
        "push edi",
        "mov edi, [esp + 12]",
        "mov esi, [esp + 16]",
        "mov ecx, [esp + 20]",
        "mov eax, edi",
        "mov edx, edi",
        "sub edx, esi",
        "cmp edx, ecx",
        "jb 2f",
        "rep movsb",
        "jmp 3f",
        "2:",
        "lea edi, [edi + ecx - 1]",
        "lea esi, [esi + ecx - 1]",
        "std",
        "rep movsb",
        "cld",
        "3:",
        "pop edi",
        "pop esi",
        "ret",
    )
}

#[unsafe(no_mangle)]
unsafe extern "C" fn memset(to: *mut u8, byte: i32, n: usize) -> *mut u8 {
    unsafe { asm!("rep stosb", inout("edi") to => _, inout("ecx") n => _, in("al") byte as u8, options(preserves_flags)) };
    to
}

#[unsafe(no_mangle)]
unsafe extern "C" fn memcmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    for i in 0..n {
        let (x, y) = unsafe { (a.add(i).read_volatile(), b.add(i).read_volatile()) };
        if x != y {
            return x as i32 - y as i32;
        }
    }
    0
}

/// Reserva a pilha de funções grandes, tocando página por página: o tamanho vem
/// em EAX e ESP sai já descontado.
#[unsafe(export_name = "\x01__chkstk")]
#[unsafe(naked)]
unsafe extern "C" fn chkstk() {
    naked_asm!(
        "push ecx",
        "lea ecx, [esp + 8]",
        "2:",
        "cmp eax, 4096",
        "jb 3f",
        "sub ecx, 4096",
        "test [ecx], ecx",
        "sub eax, 4096",
        "jmp 2b",
        "3:",
        "sub ecx, eax",
        "test [ecx], ecx",
        "mov eax, esp",
        "mov esp, ecx",
        "mov ecx, [eax]",
        "mov eax, [eax + 4]",
        "push eax",
        "ret",
    )
}

/// 64 bits por 32: a instrução do processador, com o resto.
fn div32(high: u32, low: u32, by: u32) -> (u32, u32) {
    let (q, r);
    unsafe { asm!("div {}", in(reg) by, inout("eax") low => q, inout("edx") high => r, options(pure, nomem, nostack)) };
    (q, r)
}

fn divide(a: u64, b: u64) -> (u64, u64) {
    let (high, low) = ((a >> 32) as u32, a as u32);
    if b >> 32 == 0 {
        let by = b as u32;
        let (q1, r1) = div32(0, high, by);
        let (q0, r0) = div32(r1, low, by);
        return ((q1 as u64) << 32 | q0 as u64, r0 as u64);
    }
    // Divisor grande: o quociente cabe em 32 bits, um bit por vez.
    let (mut rest, mut q, mut next) = (high as u64, 0u32, low);
    for _ in 0..32 {
        rest = rest << 1 | (next >> 31) as u64;
        next <<= 1;
        q <<= 1;
        if rest >= b {
            rest -= b;
            q |= 1;
        }
    }
    (q as u64, rest)
}

#[unsafe(export_name = "\x01__aulldiv")]
extern "stdcall" fn aulldiv(a: u64, b: u64) -> u64 {
    divide(a, b).0
}

#[unsafe(export_name = "\x01__aullrem")]
extern "stdcall" fn aullrem(a: u64, b: u64) -> u64 {
    divide(a, b).1
}

#[unsafe(export_name = "\x01__alldiv")]
extern "stdcall" fn alldiv(a: i64, b: i64) -> i64 {
    let q = divide(a.unsigned_abs(), b.unsigned_abs()).0 as i64;
    if (a < 0) != (b < 0) { q.wrapping_neg() } else { q }
}

#[unsafe(export_name = "\x01__allrem")]
extern "stdcall" fn allrem(a: i64, b: i64) -> i64 {
    let r = divide(a.unsigned_abs(), b.unsigned_abs()).1 as i64;
    if a < 0 { r.wrapping_neg() } else { r }
}
