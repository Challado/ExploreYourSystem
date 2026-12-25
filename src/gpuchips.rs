//! O chip de cada placa de vídeo pelo número PCI dela: nome do projeto,
//! arquitetura, processo de fabricação, área e ano. São dados públicos que nem o
//! Windows nem as bibliotecas dos fabricantes informam. O que não está aqui não
//! aparece na ficha: nada é adivinhado.
//!
//! Este módulo não depende do resto do programa.

pub struct Chip {
    pub name: &'static str,
    pub architecture: &'static str,
    /// O processo, em nanômetros, e quem fabrica.
    pub process: &'static str,
    /// Área em mm² (0 = não se sabe ao certo) e transistores, em milhões.
    pub area: u32,
    pub transistors: u32,
    pub year: u32,
    /// Núcleos de cada unidade de textura (só NVIDIA; 0 = não se aplica).
    pub cores_per_texture: u32,
}

type Entry = (u32, u32, Chip);

const fn chip(first: u32, last: u32, name: &'static str, architecture: &'static str, process: &'static str, area: u32, transistors: u32, year: u32, cores_per_texture: u32) -> Entry {
    (first, last, Chip { name, architecture, process, area, transistors, year, cores_per_texture })
}

const NVIDIA: &[Entry] = &[
    chip(0x0190, 0x019E, "G80", "Tesla", "90 nm (TSMC)", 484, 681, 2006, 0),
    chip(0x01D0, 0x01DF, "G72", "Curie", "90 nm (TSMC)", 81, 112, 2006, 0),
    chip(0x0290, 0x029F, "G71", "Curie", "90 nm (TSMC)", 196, 278, 2006, 0),
    chip(0x02E0, 0x02E2, "G73", "Curie", "90 / 80 nm (TSMC)", 0, 177, 2006, 0),
    chip(0x038B, 0x039F, "G73", "Curie", "90 / 80 nm (TSMC)", 0, 177, 2006, 0),
    chip(0x0400, 0x040F, "G84", "Tesla", "80 nm (TSMC)", 169, 289, 2007, 0),
    chip(0x0410, 0x041F, "G92", "Tesla", "65 / 55 nm (TSMC / UMC)", 0, 754, 2007, 0),
    chip(0x0420, 0x042F, "G86", "Tesla", "80 nm (TSMC)", 127, 210, 2007, 0),
    chip(0x05E0, 0x05FF, "GT200", "Tesla", "65 / 55 nm (TSMC)", 0, 1400, 2008, 0),
    chip(0x0600, 0x061F, "G92", "Tesla", "65 / 55 nm (TSMC / UMC)", 0, 754, 2007, 0),
    chip(0x0620, 0x063F, "G94", "Tesla", "65 / 55 nm (TSMC)", 0, 505, 2008, 0),
    chip(0x0640, 0x065F, "G96", "Tesla", "65 / 55 nm (TSMC / UMC)", 0, 314, 2008, 0),
    chip(0x06C0, 0x06DF, "GF100", "Fermi", "40 nm (TSMC)", 529, 3100, 2010, 8),
    chip(0x06E0, 0x06FF, "G98", "Tesla", "65 / 55 nm (TSMC / UMC)", 0, 210, 2007, 0),
    chip(0x0860, 0x087F, "MCP79", "Tesla", "65 nm (TSMC)", 0, 0, 2008, 0),
    chip(0x08A0, 0x08A5, "MCP89", "Tesla", "40 nm (TSMC)", 0, 0, 2010, 0),
    chip(0x0A20, 0x0A3F, "GT216", "Tesla", "40 nm (TSMC)", 100, 486, 2009, 0),
    chip(0x0A60, 0x0A7F, "GT218", "Tesla", "40 nm (TSMC)", 57, 260, 2009, 0),
    chip(0x0CA0, 0x0CBF, "GT215", "Tesla", "40 nm (TSMC)", 144, 727, 2009, 0),
    chip(0x0DC0, 0x0DDF, "GF106", "Fermi", "40 nm (TSMC)", 238, 1170, 2010, 6),
    chip(0x0DE0, 0x0DFF, "GF108", "Fermi", "40 nm (TSMC)", 116, 585, 2010, 6),
    chip(0x0E22, 0x0E3B, "GF104", "Fermi", "40 nm (TSMC)", 332, 1950, 2010, 6),
    chip(0x0F00, 0x0F06, "GF108", "Fermi", "40 nm (TSMC)", 116, 585, 2010, 6),
    chip(0x0FC0, 0x0FFF, "GK107", "Kepler", "28 nm (TSMC)", 118, 1270, 2012, 12),
    chip(0x1000, 0x103F, "GK110", "Kepler", "28 nm (TSMC)", 561, 7080, 2013, 12),
    chip(0x1040, 0x107D, "GF119", "Fermi", "40 nm (TSMC)", 79, 292, 2011, 6),
    chip(0x1080, 0x1096, "GF110", "Fermi", "40 nm (TSMC)", 520, 3000, 2010, 8),
    chip(0x109A, 0x109B, "GF110", "Fermi", "40 nm (TSMC)", 520, 3000, 2010, 8),
    chip(0x10C0, 0x10D8, "GT218", "Tesla", "40 nm (TSMC)", 57, 260, 2009, 0),
    chip(0x1140, 0x1140, "GF117", "Fermi", "28 nm (TSMC)", 0, 0, 2012, 6),
    chip(0x1180, 0x11BF, "GK104", "Kepler", "28 nm (TSMC)", 294, 3540, 2012, 12),
    chip(0x11C0, 0x11FF, "GK106", "Kepler", "28 nm (TSMC)", 221, 2540, 2012, 12),
    chip(0x1200, 0x1213, "GF114", "Fermi", "40 nm (TSMC)", 332, 1950, 2011, 6),
    chip(0x1241, 0x1251, "GF116", "Fermi", "40 nm (TSMC)", 238, 1170, 2011, 6),
    chip(0x1280, 0x12BF, "GK208", "Kepler", "28 nm (TSMC)", 0, 0, 2013, 0),
    chip(0x1340, 0x137F, "GM108", "Maxwell", "28 nm (TSMC)", 0, 0, 2014, 16),
    chip(0x1380, 0x13BF, "GM107", "Maxwell", "28 nm (TSMC)", 148, 1870, 2014, 16),
    chip(0x13C0, 0x13FF, "GM204", "Maxwell 2", "28 nm (TSMC)", 398, 5200, 2014, 16),
    chip(0x1400, 0x147F, "GM206", "Maxwell 2", "28 nm (TSMC)", 228, 2940, 2015, 16),
    chip(0x15F0, 0x15FF, "GP100", "Pascal", "16 nm (TSMC)", 610, 15300, 2016, 16),
    chip(0x1600, 0x167F, "GM204", "Maxwell 2", "28 nm (TSMC)", 398, 5200, 2014, 16),
    chip(0x17C0, 0x17FF, "GM200", "Maxwell 2", "28 nm (TSMC)", 601, 8000, 2015, 16),
    chip(0x1B00, 0x1B7F, "GP102", "Pascal", "16 nm (TSMC)", 471, 11800, 2016, 16),
    chip(0x1B80, 0x1BFF, "GP104", "Pascal", "16 nm (TSMC)", 314, 7200, 2016, 16),
    chip(0x1C00, 0x1C7F, "GP106", "Pascal", "16 nm (TSMC)", 200, 4400, 2016, 16),
    chip(0x1C80, 0x1CFF, "GP107", "Pascal", "14 nm (Samsung)", 132, 3300, 2016, 16),
    chip(0x1D00, 0x1D7F, "GP108", "Pascal", "14 nm (Samsung)", 74, 1800, 2017, 16),
    chip(0x1D80, 0x1DFF, "GV100", "Volta", "12 nm (TSMC)", 815, 21100, 2017, 16),
    chip(0x1E00, 0x1E7F, "TU102", "Turing", "12 nm (TSMC)", 754, 18600, 2018, 16),
    chip(0x1E80, 0x1EFF, "TU104", "Turing", "12 nm (TSMC)", 545, 13600, 2018, 16),
    chip(0x1F00, 0x1F7F, "TU106", "Turing", "12 nm (TSMC)", 445, 10800, 2018, 16),
    chip(0x1F80, 0x1FFF, "TU117", "Turing", "12 nm (TSMC)", 200, 4700, 2019, 16),
    chip(0x2080, 0x20FF, "GA100", "Ampere", "7 nm (TSMC)", 826, 54200, 2020, 16),
    chip(0x2180, 0x21FF, "TU116", "Turing", "12 nm (TSMC)", 284, 6600, 2019, 16),
    chip(0x2200, 0x227F, "GA102", "Ampere", "8 nm (Samsung)", 628, 28300, 2020, 32),
    chip(0x2400, 0x247F, "GA103", "Ampere", "8 nm (Samsung)", 496, 22000, 2022, 32),
    chip(0x2480, 0x24FF, "GA104", "Ampere", "8 nm (Samsung)", 392, 17400, 2020, 32),
    chip(0x2500, 0x257F, "GA106", "Ampere", "8 nm (Samsung)", 276, 12000, 2021, 32),
    chip(0x2580, 0x25FF, "GA107", "Ampere", "8 nm (Samsung)", 200, 8700, 2021, 32),
    chip(0x2680, 0x26FF, "AD102", "Ada Lovelace", "5 nm (TSMC)", 609, 76300, 2022, 32),
    chip(0x2700, 0x277F, "AD103", "Ada Lovelace", "5 nm (TSMC)", 379, 45900, 2022, 32),
    chip(0x2780, 0x27FF, "AD104", "Ada Lovelace", "5 nm (TSMC)", 294, 35800, 2023, 32),
    chip(0x2800, 0x287F, "AD106", "Ada Lovelace", "5 nm (TSMC)", 188, 22900, 2023, 32),
    chip(0x2880, 0x28FF, "AD107", "Ada Lovelace", "5 nm (TSMC)", 159, 18900, 2023, 32),
    chip(0x2B80, 0x2BFF, "GB202", "Blackwell", "5 nm (TSMC)", 750, 92200, 2025, 32),
    chip(0x2C00, 0x2C7F, "GB203", "Blackwell", "5 nm (TSMC)", 378, 45600, 2025, 32),
    chip(0x2D00, 0x2D7F, "GB206", "Blackwell", "5 nm (TSMC)", 0, 0, 2025, 32),
    chip(0x2D80, 0x2DFF, "GB207", "Blackwell", "5 nm (TSMC)", 0, 0, 2025, 32),
    chip(0x2F00, 0x2F7F, "GB205", "Blackwell", "5 nm (TSMC)", 263, 31100, 2025, 32),
];

const AMD: &[Entry] = &[
    chip(0x1114, 0x1114, "Krackan Point", "RDNA 3.5", "4 nm (TSMC)", 0, 0, 2025, 0),
    chip(0x1304, 0x1307, "Kaveri", "GCN 2", "28 nm (GlobalFoundries)", 245, 2411, 2014, 0),
    chip(0x1309, 0x1313, "Kaveri", "GCN 2", "28 nm (GlobalFoundries)", 245, 2411, 2014, 0),
    chip(0x1315, 0x131D, "Kaveri", "GCN 2", "28 nm (GlobalFoundries)", 245, 2411, 2014, 0),
    chip(0x13C0, 0x13C0, "Granite Ridge", "RDNA 2", "6 nm (TSMC)", 0, 0, 2024, 0),
    chip(0x1506, 0x1506, "Mendocino", "RDNA 2", "6 nm (TSMC)", 0, 0, 2022, 0),
    chip(0x150E, 0x150E, "Strix Point", "RDNA 3.5", "4 nm (TSMC)", 0, 0, 2024, 0),
    chip(0x1586, 0x1586, "Strix Halo", "RDNA 3.5", "4 nm (TSMC)", 0, 0, 2025, 0),
    chip(0x15BF, 0x15BF, "Phoenix", "RDNA 3", "4 nm (TSMC)", 178, 25000, 2023, 0),
    chip(0x15C8, 0x15C8, "Phoenix 2", "RDNA 3", "4 nm (TSMC)", 0, 0, 2023, 0),
    chip(0x15D8, 0x15D8, "Picasso", "GCN 5 (Vega)", "12 nm (GlobalFoundries)", 210, 4940, 2019, 0),
    chip(0x15DD, 0x15DD, "Raven Ridge", "GCN 5 (Vega)", "14 nm (GlobalFoundries)", 210, 4940, 2018, 0),
    chip(0x15E7, 0x15E7, "Barcelo", "GCN 5 (Vega)", "7 nm (TSMC)", 180, 10700, 2022, 0),
    chip(0x1636, 0x1636, "Renoir", "GCN 5 (Vega)", "7 nm (TSMC)", 156, 9800, 2020, 0),
    chip(0x1638, 0x1638, "Cezanne", "GCN 5 (Vega)", "7 nm (TSMC)", 180, 10700, 2021, 0),
    chip(0x163F, 0x163F, "Van Gogh", "RDNA 2", "7 nm (TSMC)", 0, 0, 2022, 0),
    chip(0x164C, 0x164C, "Lucienne", "GCN 5 (Vega)", "7 nm (TSMC)", 156, 9800, 2021, 0),
    chip(0x164E, 0x164E, "Raphael", "RDNA 2", "6 nm (TSMC)", 0, 0, 2022, 0),
    chip(0x1681, 0x1681, "Rembrandt", "RDNA 2", "6 nm (TSMC)", 208, 13100, 2022, 0),
    chip(0x1900, 0x1900, "Hawk Point", "RDNA 3", "4 nm (TSMC)", 178, 25000, 2023, 0),
    chip(0x1901, 0x1901, "Hawk Point 2", "RDNA 3", "4 nm (TSMC)", 0, 0, 2023, 0),
    chip(0x1902, 0x1902, "Krackan Point 2", "RDNA 3.5", "4 nm (TSMC)", 0, 0, 2025, 0),
    chip(0x6600, 0x6631, "Oland", "GCN 1", "28 nm (TSMC)", 0, 0, 2013, 0),
    chip(0x6640, 0x665F, "Bonaire", "GCN 2", "28 nm (TSMC)", 160, 2080, 2013, 0),
    chip(0x6660, 0x666F, "Hainan", "GCN 1", "28 nm (TSMC)", 0, 0, 2013, 0),
    chip(0x66A0, 0x66AF, "Vega 20", "GCN 5.1", "7 nm (TSMC)", 331, 13230, 2018, 0),
    chip(0x6700, 0x671F, "Cayman", "TeraScale 3", "40 nm (TSMC)", 389, 2640, 2010, 0),
    chip(0x6720, 0x673F, "Barts", "TeraScale 2", "40 nm (TSMC)", 255, 1700, 2010, 0),
    chip(0x6740, 0x675F, "Turks", "TeraScale 2", "40 nm (TSMC)", 118, 716, 2011, 0),
    chip(0x6760, 0x677B, "Caicos", "TeraScale 2", "40 nm (TSMC)", 67, 370, 2011, 0),
    chip(0x6780, 0x679F, "Tahiti", "GCN 1", "28 nm (TSMC)", 352, 4313, 2011, 0),
    chip(0x67A0, 0x67BF, "Hawaii", "GCN 2", "28 nm (TSMC)", 438, 6200, 2013, 0),
    chip(0x67C0, 0x67DF, "Polaris 10/20", "GCN 4", "14 nm (GlobalFoundries)", 232, 5700, 2016, 0),
    chip(0x67E0, 0x67FF, "Polaris 11/21", "GCN 4", "14 nm (GlobalFoundries)", 123, 3000, 2016, 0),
    chip(0x6800, 0x681F, "Pitcairn", "GCN 1", "28 nm (TSMC)", 212, 2800, 2012, 0),
    chip(0x6820, 0x683F, "Cape Verde", "GCN 1", "28 nm (TSMC)", 123, 1500, 2012, 0),
    chip(0x6840, 0x6843, "Thames", "TeraScale 2", "40 nm (TSMC)", 118, 716, 2012, 0),
    chip(0x6860, 0x687F, "Vega 10", "GCN 5", "14 nm (GlobalFoundries)", 495, 12500, 2017, 0),
    chip(0x6888, 0x689E, "Cypress", "TeraScale 2", "40 nm (TSMC)", 334, 2154, 2009, 0),
    chip(0x68A0, 0x68BF, "Juniper", "TeraScale 2", "40 nm (TSMC)", 166, 1040, 2009, 0),
    chip(0x68C0, 0x68DE, "Redwood", "TeraScale 2", "40 nm (TSMC)", 104, 627, 2010, 0),
    chip(0x68E0, 0x68FE, "Cedar", "TeraScale 2", "40 nm (TSMC)", 59, 292, 2010, 0),
    chip(0x6900, 0x6907, "Topaz", "GCN 3", "28 nm (TSMC)", 0, 0, 2014, 0),
    chip(0x6920, 0x6939, "Tonga", "GCN 3", "28 nm (TSMC)", 359, 5000, 2014, 0),
    chip(0x694C, 0x694F, "Polaris 22 (Vega M)", "GCN 4", "14 nm (GlobalFoundries)", 0, 0, 2018, 0),
    chip(0x6980, 0x699F, "Polaris 12", "GCN 4", "14 nm (GlobalFoundries)", 103, 2200, 2017, 0),
    chip(0x69A0, 0x69AF, "Vega 12", "GCN 5", "14 nm (GlobalFoundries)", 0, 0, 2018, 0),
    chip(0x6FDF, 0x6FDF, "Polaris 20", "GCN 4", "14 nm (GlobalFoundries)", 232, 5700, 2017, 0),
    chip(0x7300, 0x730F, "Fiji", "GCN 3", "28 nm (TSMC)", 596, 8900, 2015, 0),
    chip(0x7310, 0x731F, "Navi 10", "RDNA", "7 nm (TSMC)", 251, 10300, 2019, 0),
    chip(0x7340, 0x734F, "Navi 14", "RDNA", "7 nm (TSMC)", 158, 6400, 2019, 0),
    chip(0x7360, 0x7362, "Navi 12", "RDNA", "7 nm (TSMC)", 0, 0, 2020, 0),
    chip(0x73A0, 0x73BF, "Navi 21", "RDNA 2", "7 nm (TSMC)", 520, 26800, 2020, 0),
    chip(0x73C0, 0x73DF, "Navi 22", "RDNA 2", "7 nm (TSMC)", 335, 17200, 2021, 0),
    chip(0x73E0, 0x73EF, "Navi 23", "RDNA 2", "7 nm (TSMC)", 237, 11060, 2021, 0),
    chip(0x73F0, 0x73F0, "Navi 33", "RDNA 3", "6 nm (TSMC)", 204, 13300, 2023, 0),
    chip(0x73F1, 0x73FF, "Navi 23", "RDNA 2", "7 nm (TSMC)", 237, 11060, 2021, 0),
    chip(0x7420, 0x743F, "Navi 24", "RDNA 2", "6 nm (TSMC)", 107, 5400, 2022, 0),
    chip(0x7440, 0x745F, "Navi 31", "RDNA 3", "5 + 6 nm (TSMC)", 529, 57700, 2022, 0),
    chip(0x7460, 0x747F, "Navi 32", "RDNA 3", "5 + 6 nm (TSMC)", 346, 28100, 2023, 0),
    chip(0x7480, 0x749F, "Navi 33", "RDNA 3", "6 nm (TSMC)", 204, 13300, 2023, 0),
    chip(0x7550, 0x755F, "Navi 48", "RDNA 4", "4 nm (TSMC)", 357, 53900, 2025, 0),
    chip(0x7590, 0x759F, "Navi 44", "RDNA 4", "4 nm (TSMC)", 199, 29700, 2025, 0),
    chip(0x9400, 0x940F, "R600", "TeraScale", "80 nm (TSMC)", 420, 720, 2007, 0),
    chip(0x9440, 0x945A, "RV770", "TeraScale", "55 nm (TSMC)", 256, 956, 2008, 0),
    chip(0x9460, 0x9462, "RV790", "TeraScale", "55 nm (TSMC)", 282, 959, 2009, 0),
    chip(0x946A, 0x946A, "RV770", "TeraScale", "55 nm (TSMC)", 256, 956, 2008, 0),
    chip(0x9480, 0x949F, "RV730", "TeraScale", "55 nm (TSMC)", 146, 514, 2008, 0),
    chip(0x94A0, 0x94B4, "RV740", "TeraScale", "40 nm (TSMC)", 137, 826, 2009, 0),
    chip(0x94C1, 0x94CC, "RV610", "TeraScale", "65 nm (TSMC)", 85, 180, 2007, 0),
    chip(0x9500, 0x9519, "RV670", "TeraScale", "55 nm (TSMC)", 192, 666, 2007, 0),
    chip(0x9540, 0x955F, "RV710", "TeraScale", "55 nm (TSMC)", 73, 242, 2008, 0),
    chip(0x9580, 0x958F, "RV630", "TeraScale", "65 nm (TSMC)", 153, 390, 2007, 0),
    chip(0x9591, 0x9599, "RV635", "TeraScale", "55 nm (TSMC)", 135, 378, 2008, 0),
    chip(0x95C0, 0x95CF, "RV620", "TeraScale", "55 nm (TSMC)", 67, 181, 2008, 0),
    chip(0x9610, 0x9616, "RS780", "TeraScale", "55 nm (TSMC)", 0, 0, 2008, 0),
    chip(0x9640, 0x964F, "Sumo (Llano)", "TeraScale 2", "32 nm (GlobalFoundries)", 228, 1178, 2011, 0),
    chip(0x9710, 0x9715, "RS880", "TeraScale", "55 nm (TSMC)", 0, 0, 2009, 0),
    chip(0x9802, 0x980A, "Wrestler", "TeraScale 2", "40 nm (TSMC)", 0, 0, 2011, 0),
    chip(0x9830, 0x983D, "Kabini", "GCN 2", "28 nm (TSMC)", 0, 0, 2013, 0),
    chip(0x9850, 0x985F, "Mullins", "GCN 2", "28 nm", 0, 0, 2014, 0),
    chip(0x9874, 0x9874, "Carrizo", "GCN 3", "28 nm (GlobalFoundries)", 250, 3100, 2015, 0),
    chip(0x98E4, 0x98E4, "Stoney Ridge", "GCN 3", "28 nm (GlobalFoundries)", 0, 0, 2016, 0),
    chip(0x9900, 0x9901, "Trinity", "TeraScale 3", "32 nm (GlobalFoundries)", 246, 1303, 2012, 0),
    chip(0x9903, 0x990A, "Trinity", "TeraScale 3", "32 nm (GlobalFoundries)", 246, 1303, 2012, 0),
    chip(0x990B, 0x990F, "Richland", "TeraScale 3", "32 nm (GlobalFoundries)", 246, 1303, 2013, 0),
    chip(0x9910, 0x9919, "Trinity", "TeraScale 3", "32 nm (GlobalFoundries)", 246, 1303, 2012, 0),
    chip(0x9990, 0x9994, "Trinity", "TeraScale 3", "32 nm (GlobalFoundries)", 246, 1303, 2012, 0),
    chip(0x9995, 0x999D, "Richland", "TeraScale 3", "32 nm (GlobalFoundries)", 246, 1303, 2013, 0),
    chip(0x99A0, 0x99A4, "Trinity", "TeraScale 3", "32 nm (GlobalFoundries)", 246, 1303, 2012, 0),
];

/// As integradas dizem a geração do processador; as Arc, o próprio chip.
const INTEL: &[Entry] = &[
    chip(0x0042, 0x0046, "Ironlake", "Gen 5", "45 nm (Intel)", 0, 0, 2010, 0),
    chip(0x0100, 0x0126, "Sandy Bridge", "Gen 6", "32 nm (Intel)", 0, 0, 2011, 0),
    chip(0x0150, 0x016F, "Ivy Bridge", "Gen 7", "22 nm (Intel)", 0, 0, 2012, 0),
    chip(0x0400, 0x042F, "Haswell", "Gen 7.5", "22 nm (Intel)", 0, 0, 2013, 0),
    chip(0x0A00, 0x0A2F, "Haswell", "Gen 7.5", "22 nm (Intel)", 0, 0, 2013, 0),
    chip(0x0C00, 0x0C2F, "Haswell", "Gen 7.5", "22 nm (Intel)", 0, 0, 2013, 0),
    chip(0x0D00, 0x0D2F, "Haswell", "Gen 7.5", "22 nm (Intel)", 0, 0, 2013, 0),
    chip(0x0F30, 0x0F33, "Bay Trail", "Gen 7", "22 nm (Intel)", 0, 0, 2013, 0),
    chip(0x1600, 0x163F, "Broadwell", "Gen 8", "14 nm (Intel)", 0, 0, 2015, 0),
    chip(0x1900, 0x193F, "Skylake", "Gen 9", "14 nm (Intel)", 0, 0, 2015, 0),
    chip(0x22B0, 0x22B3, "Cherry Trail / Braswell", "Gen 8", "14 nm (Intel)", 0, 0, 2015, 0),
    chip(0x29B2, 0x29D3, "GMA 3100", "Gen 3", "90 nm (Intel)", 0, 0, 2007, 0),
    chip(0x2A02, 0x2A13, "GMA X3100", "Gen 4", "90 nm (Intel)", 0, 0, 2007, 0),
    chip(0x2A42, 0x2A43, "GMA 4500MHD", "Gen 4.5", "65 nm (Intel)", 0, 0, 2008, 0),
    chip(0x2E02, 0x2E93, "GMA X4500", "Gen 4.5", "65 nm (Intel)", 0, 0, 2008, 0),
    chip(0x3184, 0x3185, "Gemini Lake", "Gen 9.5", "14 nm (Intel)", 0, 0, 2017, 0),
    chip(0x3E90, 0x3EAF, "Coffee Lake", "Gen 9.5", "14 nm (Intel)", 0, 0, 2017, 0),
    chip(0x4500, 0x457F, "Elkhart Lake", "Gen 11", "10 nm (Intel)", 0, 0, 2021, 0),
    chip(0x4600, 0x46CF, "Alder Lake", "Gen 12 (Xe-LP)", "Intel 7 (10 nm)", 0, 0, 2021, 0),
    chip(0x46D0, 0x46D4, "Alder Lake-N", "Gen 12 (Xe-LP)", "Intel 7 (10 nm)", 0, 0, 2023, 0),
    chip(0x4905, 0x4909, "DG1", "Gen 12 (Xe-LP)", "10 nm (Intel)", 0, 0, 2020, 0),
    chip(0x4C80, 0x4C9F, "Rocket Lake", "Gen 12 (Xe-LP)", "14 nm (Intel)", 0, 0, 2021, 0),
    chip(0x4E50, 0x4E7F, "Jasper Lake", "Gen 11", "10 nm (Intel)", 0, 0, 2021, 0),
    chip(0x5690, 0x5692, "DG2-512 (ACM-G10)", "Xe-HPG (Alchemist)", "6 nm (TSMC)", 406, 21700, 2022, 0),
    chip(0x5693, 0x5695, "DG2-128 (ACM-G11)", "Xe-HPG (Alchemist)", "6 nm (TSMC)", 157, 7200, 2022, 0),
    chip(0x5696, 0x5697, "DG2-256 (ACM-G12)", "Xe-HPG (Alchemist)", "6 nm (TSMC)", 0, 0, 2023, 0),
    chip(0x56A0, 0x56A2, "DG2-512 (ACM-G10)", "Xe-HPG (Alchemist)", "6 nm (TSMC)", 406, 21700, 2022, 0),
    chip(0x56A3, 0x56A4, "DG2-256 (ACM-G12)", "Xe-HPG (Alchemist)", "6 nm (TSMC)", 0, 0, 2023, 0),
    chip(0x56A5, 0x56A6, "DG2-128 (ACM-G11)", "Xe-HPG (Alchemist)", "6 nm (TSMC)", 157, 7200, 2022, 0),
    chip(0x56B0, 0x56B1, "DG2-128 (ACM-G11)", "Xe-HPG (Alchemist)", "6 nm (TSMC)", 157, 7200, 2022, 0),
    chip(0x56B2, 0x56B3, "DG2-256 (ACM-G12)", "Xe-HPG (Alchemist)", "6 nm (TSMC)", 0, 0, 2023, 0),
    chip(0x5900, 0x593F, "Kaby Lake", "Gen 9.5", "14 nm (Intel)", 0, 0, 2016, 0),
    chip(0x5A84, 0x5A85, "Apollo Lake", "Gen 9", "14 nm (Intel)", 0, 0, 2016, 0),
    chip(0x6420, 0x64B0, "Lunar Lake", "Xe2-LPG", "3 nm (TSMC)", 0, 0, 2024, 0),
    chip(0x7D40, 0x7D40, "Meteor Lake", "Xe-LPG", "5 nm (TSMC)", 0, 0, 2023, 0),
    chip(0x7D41, 0x7D41, "Arrow Lake", "Xe-LPG", "5 nm (TSMC)", 0, 0, 2024, 0),
    chip(0x7D45, 0x7D45, "Meteor Lake", "Xe-LPG", "5 nm (TSMC)", 0, 0, 2023, 0),
    chip(0x7D51, 0x7D51, "Arrow Lake", "Xe-LPG+", "5 nm (TSMC)", 0, 0, 2025, 0),
    chip(0x7D55, 0x7D55, "Meteor Lake", "Xe-LPG", "5 nm (TSMC)", 0, 0, 2023, 0),
    chip(0x7D60, 0x7D60, "Meteor Lake", "Xe-LPG", "5 nm (TSMC)", 0, 0, 2023, 0),
    chip(0x7D67, 0x7D67, "Arrow Lake", "Xe-LPG", "5 nm (TSMC)", 0, 0, 2024, 0),
    chip(0x7DD1, 0x7DD1, "Arrow Lake", "Xe-LPG+", "5 nm (TSMC)", 0, 0, 2025, 0),
    chip(0x7DD5, 0x7DD5, "Meteor Lake", "Xe-LPG", "5 nm (TSMC)", 0, 0, 2023, 0),
    chip(0x87C0, 0x87CA, "Amber Lake", "Gen 9.5", "14 nm (Intel)", 0, 0, 2018, 0),
    chip(0x8A50, 0x8A7F, "Ice Lake", "Gen 11", "10 nm (Intel)", 0, 0, 2019, 0),
    chip(0x9A40, 0x9AFF, "Tiger Lake", "Gen 12 (Xe-LP)", "10 nm (Intel)", 0, 0, 2020, 0),
    chip(0x9B20, 0x9BFF, "Comet Lake", "Gen 9.5", "14 nm (Intel)", 0, 0, 2019, 0),
    chip(0xA001, 0xA012, "Pineview", "Gen 3", "45 nm (Intel)", 0, 0, 2010, 0),
    chip(0xA720, 0xA7AF, "Raptor Lake", "Gen 12 (Xe-LP)", "Intel 7 (10 nm)", 0, 0, 2022, 0),
    chip(0xB080, 0xB0BF, "Panther Lake", "Xe3-LPG", "Intel 3 / 3 nm (TSMC)", 0, 0, 2026, 0),
    chip(0xB640, 0xB640, "Arrow Lake", "Xe-LPG", "5 nm (TSMC)", 0, 0, 0, 0),
    chip(0xE200, 0xE21F, "BMG-G21", "Xe2-HPG (Battlemage)", "5 nm (TSMC)", 272, 19600, 2024, 0),
    chip(0xE220, 0xE223, "BMG-G31", "Xe2-HPG (Battlemage)", "5 nm (TSMC)", 368, 27700, 2026, 0),
];

/// O chip de uma placa, pelos números PCI do fabricante e do dispositivo.
pub fn find(vendor: u32, device: u32) -> Option<&'static Chip> {
    let list = match vendor {
        0x10DE => NVIDIA,
        0x1002 => AMD,
        0x8086 => INTEL,
        _ => return None,
    };
    list.iter().find(|(first, last, _)| (*first..=*last).contains(&device)).map(|(_, _, chip)| chip)
}

/// Quem montou a placa (ou o notebook), pelo número PCI dele.
pub fn board_maker(id: u32) -> &'static str {
    match id {
        0x1019 => "ECS",
        0x1025 => "Acer",
        0x1028 => "Dell",
        0x103C => "HP",
        0x1043 => "ASUS",
        0x104D => "Sony",
        0x106B => "Apple",
        0x107B => "Gateway",
        0x10B0 => "Gainward",
        0x10CF => "Fujitsu",
        0x10DE => "NVIDIA",
        0x1002 | 0x1022 => "AMD",
        0x1179 => "Toshiba",
        0x144D => "Samsung",
        0x1458 => "Gigabyte",
        0x1462 => "MSI",
        0x148C => "PowerColor",
        0x1558 => "Clevo",
        0x1569 => "Palit",
        0x1682 => "XFX",
        0x174B | 0x1DA2 => "Sapphire",
        0x17AA => "Lenovo",
        0x1849 => "ASRock",
        0x1854 => "LG",
        0x196E => "PNY",
        0x19DA => "Zotac",
        0x19E5 => "Huawei",
        0x1A58 => "Razer",
        0x1B4C => "KFA2 / Galax",
        0x1D72 => "Xiaomi",
        0x1E83 => "Huanan",
        0x3842 => "EVGA",
        0x7377 => "Colorful",
        0x8086 => "Intel",
        0x1414 => "Microsoft",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Um número cai num chip só, e as faixas estão em ordem.
    #[test]
    fn faixas_sem_sobreposicao() {
        for list in [NVIDIA, AMD, INTEL] {
            assert!(list.iter().all(|(first, last, _)| first <= last));
            assert!(list.windows(2).all(|pair| pair[0].1 < pair[1].0), "faixas fora de ordem");
        }
    }

    #[test]
    fn placas_conhecidas() {
        let name = |vendor, device| find(vendor, device).map(|chip| chip.name);
        assert_eq!(name(0x10DE, 0x1F91), Some("TU117"));
        assert_eq!(name(0x10DE, 0x2882), Some("AD107"));
        assert_eq!(name(0x8086, 0x9A60), Some("Tiger Lake"));
        assert_eq!(name(0x1002, 0x73DF), Some("Navi 22"));
        assert_eq!([name(0x10DE, 0x1244), name(0x1002, 0x9614), name(0x1002, 0x73F0), name(0x1002, 0x1308), name(0x8086, 0xB081)], [Some("GF116"), Some("RS780"), Some("Navi 33"), None, Some("Panther Lake")]);
        assert_eq!((name(0x1414, 0x8C), name(0x10DE, 0x0001)), (None, None));
    }
}
