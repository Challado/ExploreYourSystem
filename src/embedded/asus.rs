//! As placas-mãe de mesa da ASUS que têm um controlador próprio, além do chip de sensores: é ele
//! quem mede o VRM, o chipset, a água e as sondas que a pessoa liga na placa. A mesma memória
//! muda de lugar de uma geração para outra; só se lê nas placas em que ela é conhecida.
//!
//! O controlador mostra a memória em páginas. A primeira costuma estar escolhida, e dela só se
//! lê; para as outras é preciso escrever qual se quer, e a de antes volta no fim. Por isso, e
//! porque o BIOS usa a mesma porta, tudo isto só acontece se a pessoa autorizar.

use super::{byte, set_byte};
use crate::firmware::{Measures, Seen, source};
use crate::sensors::Kind;
use crate::superio::Ports;

/// As portas do controlador na norma ACPI.
const DATA: u16 = 0x62;
const COMMAND: u16 = 0x66;
const PLACE: (u16, u16) = (DATA, COMMAND);
/// Onde se lê e se escolhe a página.
const PAGE: u8 = 0xFF;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Spot {
    Chipset,
    Socket,
    Package,
    Board,
    Probe,
    Probe2,
    Vrm,
    VrmEast,
    VrmWest,
    WaterIn,
    WaterOut,
    BlockIn,
    BlockOut,
    Extra1,
    Extra2,
    Extra3,
    FanOptional,
    FanVrm,
    FanVrmEast,
    FanVrmWest,
    FanChipset,
    FanUsb4,
    FanM2,
    Flow,
    Current,
    Core,
}
use Spot::*;

impl Spot {
    fn name(self) -> String {
        let fan = |of: &str| format!("Ventoinha do {of}");
        let name = match self {
            Chipset => "Chipset",
            Socket => "Soquete do processador",
            Package => "Processador, medido pela placa",
            Board => "Placa-mãe",
            Probe => "Sonda 1",
            Probe2 => "Sonda 2",
            Vrm => "VRM",
            VrmEast => "VRM 1",
            VrmWest => "VRM 2",
            WaterIn => "Água na entrada",
            WaterOut => "Água na saída",
            BlockIn => "Água na entrada do bloco",
            BlockOut => "Água na saída do bloco",
            Extra1 => "Sonda 3",
            Extra2 => "Sonda 4",
            Extra3 => "Sonda 5",
            FanOptional => "Ventoinha CPU_OPT",
            FanVrm => return fan("VRM"),
            FanVrmEast => return fan("VRM 1"),
            FanVrmWest => return fan("VRM 2"),
            FanChipset => return fan("chipset"),
            FanUsb4 => return fan("USB4"),
            FanM2 => return fan("M.2"),
            Flow => "Medidor de vazão",
            Current => "Corrente do processador",
            Core => "Tensão do núcleo",
        };
        name.to_string()
    }

    fn kind(self) -> Kind {
        match self {
            FanOptional | FanVrm | FanVrmEast | FanVrmWest | FanChipset | FanUsb4 | FanM2 | Flow => Kind::Fan,
            Current => Kind::Current,
            Core => Kind::Voltage,
            _ => Kind::Temperature,
        }
    }

    /// Dois bytes, o alto primeiro, ou um só.
    fn wide(self) -> bool {
        matches!(self.kind(), Kind::Fan | Kind::Voltage)
    }
}

/// Uma geração: a página e o lugar de cada medida.
type Map = &'static [(Spot, u8, u8)];

const AMD_400: Map = &[
    (Chipset, 0, 0x3A),
    (Socket, 0, 0x3B),
    (Board, 0, 0x3C),
    (Probe, 0, 0x3D),
    (Vrm, 0, 0x3E),
    (Core, 0, 0xA2),
    (FanVrm, 0, 0xB2),
    (Flow, 0, 0xB4),
    (FanOptional, 0, 0xBC),
    (Current, 0, 0xF4),
    (WaterOut, 1, 0x0B),
    (WaterIn, 1, 0x0D),
];
const AMD_500: Map = &[
    (Chipset, 0, 0x3A),
    (Socket, 0, 0x3B),
    (Board, 0, 0x3C),
    (Probe, 0, 0x3D),
    (Vrm, 0, 0x3E),
    (Core, 0, 0xA2),
    (FanOptional, 0, 0xB0),
    (FanVrm, 0, 0xB2),
    (FanChipset, 0, 0xB4),
    (Flow, 0, 0xBC),
    (Current, 0, 0xF4),
    (WaterIn, 1, 0x00),
    (WaterOut, 1, 0x01),
    (BlockIn, 1, 0x02),
    (BlockOut, 1, 0x03),
    (Extra1, 1, 0x09),
    (Probe2, 1, 0x0A),
    (Extra2, 1, 0x0B),
    (Extra3, 1, 0x0C),
];
const AMD_600: Map = &[(Socket, 0, 0x30), (Package, 0, 0x31), (Board, 0, 0x32), (Vrm, 0, 0x33), (Probe, 0, 0x36), (FanOptional, 0, 0xB0), (WaterIn, 1, 0x00), (WaterOut, 1, 0x01)];
const AMD_TRX: Map = &[(Socket, 0, 0x30), (Package, 0, 0x31), (VrmEast, 0, 0x33), (VrmWest, 0, 0x34), (FanOptional, 0, 0xB0), (FanVrmEast, 0, 0xB4), (FanVrmWest, 0, 0xBC), (Probe, 1, 0x04)];
const AMD_WRX: Map = &[(Package, 0, 0x31), (FanOptional, 0, 0xB0), (FanVrmWest, 0, 0xB4), (FanUsb4, 0, 0xB6), (FanVrmEast, 0, 0xBC), (FanM2, 0, 0xBE), (Probe, 1, 0x04)];
const INTEL_200: Map = &[(Chipset, 0, 0x3A), (Socket, 0, 0x3B), (Board, 0, 0x3C), (Probe, 0, 0x3D), (FanOptional, 0, 0xBC)];
const INTEL_300: Map = &[
    (Chipset, 0, 0x3A),
    (Socket, 0, 0x3B),
    (Board, 0, 0x3C),
    (Probe, 0, 0x3D),
    (Vrm, 0, 0x3E),
    (FanOptional, 0, 0xB0),
    (FanVrm, 0, 0xB2),
    (Flow, 0, 0xBC),
    (WaterIn, 1, 0x00),
    (WaterOut, 1, 0x01),
];
const INTEL_600: Map = &[(Probe, 0, 0x3D), (Vrm, 0, 0x3E), (Flow, 0, 0xBE), (WaterIn, 1, 0x00), (WaterOut, 1, 0x01), (BlockIn, 1, 0x02)];
const INTEL_700: Map = &[(Vrm, 0, 0x33), (FanOptional, 0, 0xB0), (Probe, 1, 0x09), (Probe2, 1, 0x05)];

/// As placas de cada geração e o que cada uma tem ligado.
const BOARDS: &[(&[&str], Map, &[Spot])] = &[
    (&["PRIME X470-PRO"], AMD_400, &[Chipset, Socket, Board, Probe, Vrm, FanOptional, Current, Core]),
    (&["ROG STRIX X470-I GAMING"], AMD_400, &[Chipset, Socket, Board, Probe, Vrm, Current, Core]),
    (&["PRIME X570-PRO"], AMD_500, &[Chipset, Socket, Board, Vrm, Probe, FanChipset]),
    (&["ProArt B550-CREATOR"], AMD_500, &[Chipset, Socket, Board, Probe, FanOptional]),
    (&["ProArt X570-CREATOR WIFI"], AMD_500, &[Chipset, Socket, Board, Vrm, Probe, FanOptional, Current, Core]),
    (&["Pro WS X570-ACE"], AMD_500, &[Chipset, Socket, Board, Vrm, Probe, FanChipset, Current, Core]),
    (&["ROG CROSSHAIR VIII DARK HERO"], AMD_500, &[Chipset, Socket, Board, Probe, Vrm, WaterIn, WaterOut, FanOptional, Flow, Current, Core]),
    (
        &["ROG CROSSHAIR VIII FORMULA", "ROG CROSSHAIR VIII HERO", "ROG CROSSHAIR VIII HERO (WI-FI)"],
        AMD_500,
        &[Chipset, Socket, Board, Probe, Vrm, WaterIn, WaterOut, FanOptional, FanChipset, Flow, Current, Core],
    ),
    (&["ROG CROSSHAIR VIII IMPACT"], AMD_500, &[Chipset, Socket, Board, Probe, Vrm, FanChipset, Current, Core]),
    (&["ROG STRIX B550-E GAMING"], AMD_500, &[Chipset, Socket, Board, Probe, Vrm, FanOptional]),
    (&["ROG STRIX B550-I GAMING"], AMD_500, &[Chipset, Socket, Board, Probe, Vrm, FanVrm, Current, Core]),
    (&["ROG STRIX X570-E GAMING"], AMD_500, &[Chipset, Socket, Board, Probe, FanChipset, Current, Core]),
    (&["ROG STRIX X570-E GAMING WIFI II"], AMD_500, &[Chipset, Socket, Board, Probe, Current, Core]),
    (&["ROG STRIX X570-F GAMING"], AMD_500, &[Chipset, Socket, Board, Probe, FanChipset]),
    (&["ROG STRIX X570-I GAMING"], AMD_500, &[Chipset, Vrm, Probe, FanVrm, FanChipset, Current, Core]),
    (
        &["ROG ZENITH II EXTREME", "ROG ZENITH II EXTREME ALPHA"],
        AMD_500,
        &[Chipset, Socket, Board, Probe, Vrm, WaterIn, WaterOut, FanOptional, FanChipset, FanVrm, Flow, Current, Core, BlockIn, BlockOut, Probe2, Extra1, Extra2, Extra3],
    ),
    (&["ROG CROSSHAIR X670E GENE", "ProArt X670E-CREATOR WIFI", "ROG STRIX X870-F GAMING WIFI"], AMD_600, &[Socket, Package, Probe, Board, Vrm]),
    (&["ROG CROSSHAIR X670E HERO"], AMD_600, &[Socket, Package, Board, Vrm, WaterIn, WaterOut]),
    (&["PRIME X670E-PRO WIFI", "ProArt X870E-CREATOR WIFI", "ROG STRIX X870E-H GAMING WIFI7"], AMD_600, &[Socket, Package, Board, Vrm, Probe, FanOptional]),
    (&["ROG STRIX X670E-E GAMING WIFI", "ROG STRIX X670E-I GAMING WIFI", "ROG STRIX B850-I GAMING WIFI", "ROG STRIX X870-I GAMING WIFI"], AMD_600, &[Socket, Package, Board, Vrm]),
    (&["ROG STRIX B650E-I GAMING WIFI"], AMD_600, &[Vrm, Probe, Socket, Board]),
    (&["TUF GAMING X670E-PLUS", "TUF GAMING X670E-PLUS WIFI"], AMD_600, &[Socket, Package, Board, Vrm, WaterIn, WaterOut, FanOptional]),
    (&["ROG STRIX X870E-E GAMING WIFI"], AMD_600, &[Socket, Package, Board, Vrm, FanOptional]),
    (&["Pro WS TRX50-SAGE WIFI"], AMD_TRX, &[Socket, Package, VrmEast, VrmWest, FanOptional, FanVrmEast, FanVrmWest, Probe]),
    (&["Pro WS WRX90E-SAGE SE"], AMD_WRX, &[Package, Probe, FanOptional, FanUsb4, FanM2, FanVrmEast, FanVrmWest]),
    (&["PRIME Z270-A"], INTEL_200, &[Chipset, Socket, Board, Probe, FanOptional]),
    (&["MAXIMUS VI HERO", "ROG MAXIMUS XI HERO", "ROG MAXIMUS XI HERO (WI-FI)"], INTEL_300, &[Chipset, Socket, Board, Probe, Vrm, WaterIn, WaterOut, FanOptional, Flow]),
    (&["ROG STRIX Z390-F GAMING"], INTEL_300, &[Chipset, Vrm, Probe, FanOptional]),
    (&["ROG STRIX Z490-F GAMING"], INTEL_300, &[Chipset, Socket, Board, Probe, Vrm, FanOptional, FanVrm]),
    (&["ROG MAXIMUS Z690 FORMULA"], INTEL_600, &[Probe, Vrm, WaterIn, WaterOut, Flow]),
    (&["ROG STRIX Z690-A GAMING WIFI D4", "ROG STRIX Z690-E GAMING WIFI"], INTEL_600, &[Probe, Vrm]),
    (&["ROG STRIX Z790-E GAMING WIFI II"], INTEL_700, &[Probe, Vrm, FanOptional]),
    (&["ROG STRIX Z790-I GAMING WIFI"], INTEL_700, &[Probe, Probe2, Vrm]),
];

/// O que ler nesta placa: a página, o lugar e a medida, uma página de cada vez.
fn plan(board: &str) -> Option<Vec<(Spot, u8, u8)>> {
    let (_, map, spots) = BOARDS.iter().find(|(names, ..)| names.iter().any(|name| name.eq_ignore_ascii_case(board)))?;
    let mut out: Vec<_> = map.iter().filter(|(spot, ..)| spots.contains(spot)).copied().collect();
    out.sort_by_key(|(_, page, _)| *page);
    Some(out)
}

pub fn known(maker: &str, board: &str) -> bool {
    maker.to_uppercase().starts_with("ASUSTEK") && plan(board).is_some()
}

pub fn read(ports: &mut impl Ports, board: &str, seen: &mut Seen) -> Option<Measures> {
    let plan = plan(board)?;
    let first = byte(ports, PLACE, PAGE).filter(|page| *page <= 3)?;
    let mut now = first;
    let mut out = Measures::default();
    let mut whole = true;
    for (index, (spot, page, at)) in plan.iter().enumerate() {
        if now != *page {
            // A página pedida tem de ser a que ficou.
            whole = set_byte(ports, PLACE, PAGE, *page).is_some() && byte(ports, PLACE, PAGE) == Some(*page);
            now = *page;
        }
        let raw = if !whole {
            None
        } else if spot.wide() {
            byte(ports, PLACE, *at).and_then(|high| Some(u16::from_be_bytes([high, byte(ports, PLACE, at + 1)?])))
        } else {
            byte(ports, PLACE, *at).map(u16::from)
        };
        let Some(raw) = raw else {
            whole = false;
            break;
        };
        let (name, source) = (spot.name(), source("ASUS"));
        match spot.kind() {
            Kind::Fan => out.fans.extend(seen.rpm(index, raw as f32).map(|rpm| (name, rpm, source))),
            Kind::Voltage if (100..=2500).contains(&raw) => out.other(&name, Kind::Voltage, raw as f32 / 1000.0, &source),
            Kind::Current if raw < 0xFF => out.other(&name, Kind::Current, raw as f32, &source),
            Kind::Temperature => out.temperature(&name, raw as u8 as i8 as f32, &source),
            _ => {}
        }
    }
    // Se o BIOS trocou de página no meio, os números podem ser de outro lugar.
    whole &= byte(ports, PLACE, PAGE) == Some(now);
    if now != first {
        set_byte(ports, PLACE, PAGE, first);
    }
    whole.then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Um controlador de mentira: páginas, o pedido em andamento e a resposta que espera.
    struct Fake {
        pages: [[u8; 256]; 4],
        page: u8,
        steps: Vec<u8>,
        answer: Option<u8>,
        writes: usize,
        /// O BIOS mexe na página a esta altura.
        meddles: usize,
        reads: usize,
    }

    impl Ports for Fake {
        fn read(&mut self, port: u16) -> Option<u8> {
            match port {
                COMMAND => Some(self.answer.is_some() as u8),
                DATA => self.answer.take(),
                _ => panic!("porta {port:x}"),
            }
        }

        fn write(&mut self, port: u16, value: u8) -> Option<()> {
            if port == COMMAND {
                self.steps = vec![value];
                return Some(());
            }
            self.steps.push(value);
            match self.steps[..] {
                [0x80, PAGE] => self.answer = Some(self.page),
                [0x80, at] => {
                    self.reads += 1;
                    self.answer = Some(self.pages[self.page as usize][at as usize]);
                    if self.reads == self.meddles {
                        self.page = 2;
                    }
                }
                [0x81, PAGE, page] => (self.page, self.writes) = (page, self.writes + 1),
                [0x81, at, _] => assert_eq!(at, PAGE, "só a página se escreve"),
                _ => {}
            }
            Some(())
        }

        fn find_windows(&mut self) -> Option<()> {
            None
        }
    }

    fn fake() -> Fake {
        let mut pages = [[0u8; 256]; 4];
        (pages[0][0x3A], pages[0][0x3B], pages[0][0x3C], pages[0][0x3D], pages[0][0x3E]) = (58, 45, 38, 0xD8, 51);
        (pages[0][0xA2], pages[0][0xA3], pages[0][0xB4], pages[0][0xB5], pages[0][0xF4]) = (0x04, 0xE2, 0x0A, 0x28, 33);
        (pages[1][0], pages[1][1]) = (31, 34);
        Fake { pages, page: 0, steps: Vec::new(), answer: None, writes: 0, meddles: 0, reads: 0 }
    }

    #[test]
    fn so_leitura_na_primeira_pagina() {
        let mut ports = fake();
        let out = read(&mut ports, "ROG STRIX X570-E GAMING", &mut Seen::default()).unwrap();
        assert_eq!(out.temperatures.iter().map(|(name, celsius, _)| (name.as_str(), *celsius)).collect::<Vec<_>>(), [("Chipset", 58.0), ("Soquete do processador", 45.0), ("Placa-mãe", 38.0)], "a sonda que não há fica de fora");
        assert_eq!(out.fans[0].1, 2600.0);
        assert_eq!(out.others.iter().map(|r| r.value.clone()).collect::<Vec<_>>(), [crate::sensors::Value::Number(1.25), crate::sensors::Value::Number(33.0)]);
        assert_eq!(ports.writes, 0);
    }

    #[test]
    fn a_pagina_volta() {
        let mut ports = fake();
        let out = read(&mut ports, "ROG CROSSHAIR VIII HERO", &mut Seen::default()).unwrap();
        assert!(out.temperatures.iter().any(|(name, celsius, _)| name == "Água na entrada" && *celsius == 31.0));
        assert_eq!((ports.page, ports.writes), (0, 2));
        // Outro mexeu no meio: nada do que veio vale.
        let mut ports = Fake { meddles: 3, ..fake() };
        assert!(read(&mut ports, "ROG STRIX X570-E GAMING", &mut Seen::default()).is_none());
    }

    #[test]
    fn so_placas_conhecidas() {
        assert!(known("ASUSTeK COMPUTER INC.", "ROG STRIX X570-E GAMING"));
        assert!(!known("ASUSTeK COMPUTER INC.", "PRIME H610M-K") && !known("Gigabyte", "ROG STRIX X570-E GAMING"));
        for (names, map, spots) in BOARDS {
            assert!(spots.iter().all(|spot| map.iter().any(|(known, ..)| known == spot)), "{names:?}");
            assert!(map.iter().all(|(_, page, _)| *page <= 3));
        }
    }
}
