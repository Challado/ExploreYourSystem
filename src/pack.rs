//! Compressão dos catálogos de idioma embutidos no executável.
//!
//! São dezenas de textos pequenos que só se leem uma vez, ao abrir: vale
//! espremer bem e gastar uns milésimos na leitura. Cada bit é previsto pelo
//! que veio antes (contextos de um a seis bytes e a palavra em curso), as
//! previsões são combinadas por pesos que se ajustam sozinhos, e o resultado
//! alimenta um codificador aritmético. Tudo em inteiros: o que o `build.rs`
//! grava numa máquina se lê igual em qualquer outra.
//!
//! Este arquivo é compilado duas vezes: no `build.rs` (grava) e no programa (lê).

/// Quantos contextos preveem cada bit.
const MODELS: usize = 7;
/// Tamanho de cada tabela de previsões (potência de dois).
const SLOTS: usize = 1 << 18;
/// O peso inicial de cada previsão, em 1/65536.
const START: i32 = 22000;

/// ln(p / (1 - p)), com p em 1/4096 e o resultado em 1/256.
fn stretch_table() -> Vec<i32> {
    let mut table = vec![0; 4096];
    let mut at = 0;
    for x in -2047..=2047 {
        let p = squash(x);
        for slot in table.iter_mut().take(p as usize + 1).skip(at) {
            *slot = x;
        }
        at = at.max(p as usize + 1);
    }
    for slot in table.iter_mut().skip(at) {
        *slot = 2047;
    }
    table
}

/// O inverso de `stretch`: 4096 / (1 + e^(-x/256)), por interpolação.
fn squash(x: i32) -> i32 {
    const T: [i32; 33] = [
        1, 2, 3, 6, 10, 16, 27, 45, 73, 120, 194, 310, 488, 747, 1101, 1546, 2047, 2549, 2994, 3348, 3607, 3785, 3901, 3975, 4024, 4050, 4068,
        4079, 4085, 4089, 4092, 4093, 4094,
    ];
    if x > 2047 {
        return 4095;
    }
    if x < -2047 {
        return 0;
    }
    let (weight, at) = (x & 127, ((x >> 7) + 16) as usize);
    (T[at] * (128 - weight) + T[at + 1] * weight + 64) >> 7
}

/// Teto da contagem: acima dele a previsão continua acompanhando mudanças.
const LIMIT: u32 = 60;

struct Model {
    stretch: Vec<i32>,
    /// Previsões de cada contexto: a chance de vir 1 (em 1/2^22) e, nos dez bits
    /// de baixo, quantas vezes o contexto já apareceu.
    tables: Vec<u32>,
    weights: Vec<[i32; MODELS]>,
    hashes: [u32; MODELS],
    slots: [usize; MODELS],
    inputs: [i32; MODELS],
    history: u64,
    word: u32,
    /// Os bits já vistos do byte em curso, com um 1 na frente.
    partial: usize,
    guess: i32,
}

impl Model {
    fn new() -> Self {
        let mut model = Self {
            stretch: stretch_table(),
            tables: vec![1 << 31; SLOTS * MODELS],
            weights: vec![[START; MODELS]; 256],
            hashes: [0; MODELS],
            slots: [0; MODELS],
            inputs: [0; MODELS],
            history: 0,
            word: 0,
            partial: 1,
            guess: 2048,
        };
        model.predict();
        model
    }

    /// Escolhe a previsão de cada contexto e as combina em `guess` (1/4096).
    fn predict(&mut self) {
        let mut sum = 0i64;
        for model in 0..MODELS {
            let hash = (self.hashes[model] ^ (self.partial as u32).wrapping_mul(0x9E37_79B1)).wrapping_mul(0x2545_F491);
            let slot = model * SLOTS + (hash >> 14) as usize;
            self.slots[model] = slot;
            self.inputs[model] = self.stretch[self.tables[slot] as usize >> 20];
            sum += self.inputs[model] as i64 * self.weights[self.partial][model] as i64;
        }
        self.guess = squash((sum >> 16) as i32).clamp(1, 4095);
    }

    fn update(&mut self, bit: u32) {
        let error = ((bit as i32) << 12) - self.guess;
        for model in 0..MODELS {
            self.weights[self.partial][model] += (self.inputs[model] * error * 2 + 0x200) >> 10;
            // Quanto mais visto o contexto, menos uma novidade mexe na previsão.
            let slot = &mut self.tables[self.slots[model]];
            let (p, seen) = (*slot >> 10, *slot & 1023);
            let target = if bit == 1 { (1 << 22) - 1 } else { 0 };
            let p = p as i64 + (target - p as i64) * 2 / (2 * seen as i64 + 3);
            *slot = (p as u32) << 10 | (seen + 1).min(LIMIT);
        }
        self.partial = self.partial << 1 | bit as usize;
        if self.partial >= 256 {
            let byte = self.partial as u8;
            self.partial = 1;
            self.history = self.history << 8 | byte as u64;
            self.word = if byte.is_ascii_alphabetic() || byte >= 128 { self.word.wrapping_add(byte as u32 + 1).wrapping_mul(0x2F0B_4C47) } else { 0 };
            for (model, order) in [0u32, 1, 2, 3, 4, 6].into_iter().enumerate() {
                let kept = self.history & ((1u64 << (8 * order)) - 1);
                self.hashes[model] = ((kept ^ kept >> 29).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32) as u32;
            }
            self.hashes[6] = self.word ^ 0x5BD1_E995;
        }
        self.predict();
    }
}

#[allow(dead_code)] // só o `build.rs` grava
pub fn pack(data: &[u8]) -> Vec<u8> {
    let mut out = (data.len() as u32).to_le_bytes().to_vec();
    let mut model = Model::new();
    let (mut low, mut high) = (0u32, u32::MAX);
    for byte in data {
        for shift in (0..8).rev() {
            let bit = (byte >> shift & 1) as u32;
            let middle = low + ((high - low) as u64 * model.guess as u64 >> 12) as u32;
            if bit == 1 { high = middle } else { low = middle + 1 }
            model.update(bit);
            while low >> 24 == high >> 24 {
                out.push((high >> 24) as u8);
                (low, high) = (low << 8, high << 8 | 255);
            }
        }
    }
    out.extend(low.wrapping_add(1).max(low).to_be_bytes());
    out
}

#[allow(dead_code)] // só o programa lê
pub fn unpack(packed: &[u8]) -> Vec<u8> {
    let Some((length, packed)) = packed.split_at_checked(4) else { return Vec::new() };
    let length = u32::from_le_bytes([length[0], length[1], length[2], length[3]]) as usize;
    let mut input = packed.iter().copied().chain(std::iter::repeat(0));
    let mut next = || input.next().unwrap_or(0) as u32;
    let mut code = (0..4).fold(0u32, |code, _| code << 8 | next());
    let mut model = Model::new();
    let (mut low, mut high) = (0u32, u32::MAX);
    let mut out = Vec::with_capacity(length);
    for _ in 0..length {
        let mut byte = 0u8;
        for _ in 0..8 {
            let middle = low + ((high - low) as u64 * model.guess as u64 >> 12) as u32;
            let bit = u32::from(code <= middle);
            if bit == 1 { high = middle } else { low = middle + 1 }
            model.update(bit);
            byte = byte << 1 | bit as u8;
            while low >> 24 == high >> 24 {
                (low, high) = (low << 8, high << 8 | 255);
                code = code << 8 | next();
            }
        }
        out.push(byte);
    }
    out
}
