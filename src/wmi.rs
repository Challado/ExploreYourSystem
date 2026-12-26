//! Consultas ao WMI por COM (IWbemLocator / IWbemServices).
//!
//! Cada função pública é independente: inicia o COM na thread que a chamou,
//! conecta ao namespace, faz o trabalho e desfaz tudo antes de voltar. Foram
//! pensadas para rodar em threads de trabalho curtas, nunca na thread da janela.

use std::time::{Duration, Instant};

use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
    CoSetProxyBlanket, CoUninitialize, EOAC_NONE, GetErrorInfo, RPC_C_AUTHN_LEVEL_CALL,
    RPC_C_IMP_LEVEL_IMPERSONATE, SAFEARRAY,
};
use windows::Win32::System::Ole::{
    SafeArrayAccessData, SafeArrayGetDim, SafeArrayGetElement, SafeArrayGetLBound, SafeArrayGetUBound,
    SafeArrayUnaccessData,
};
use windows::Win32::System::Variant::{
    InitVariantFromBuffer, VARIANT, VT_ARRAY, VT_BOOL, VT_BSTR, VT_DISPATCH, VT_EMPTY, VT_I1, VT_I2, VT_I4, VT_I8,
    VT_INT, VT_NULL, VT_R4, VT_R8, VT_TYPEMASK, VT_UI1, VT_UI2, VT_UI4, VT_UI8, VT_UINT,
    VT_UNKNOWN, VariantClear,
};
use windows::Win32::System::Wmi::{
    CIM_BOOLEAN, CIM_CHAR16, CIM_DATETIME, CIM_FLAG_ARRAY, CIM_OBJECT, CIM_REAL32, CIM_REAL64,
    CIM_REFERENCE, CIM_SINT8, CIM_SINT16, CIM_SINT32, CIM_SINT64, CIM_STRING, CIM_UINT8,
    CIM_UINT16, CIM_UINT32, CIM_UINT64, IEnumWbemClassObject, IWbemClassObject, IWbemLocator,
    IWbemQualifierSet, IWbemServices, WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_NONSYSTEM_ONLY,
    WBEM_FLAG_RETURN_IMMEDIATELY, WBEM_FLAG_UPDATE_ONLY, WBEM_FLAG_USE_AMENDED_QUALIFIERS, WBEM_GENERIC_FLAG_TYPE, WBEM_S_TIMEDOUT, WbemLocator,
};
use windows::core::{BSTR, HRESULT, IUnknown, Interface, PCWSTR, Param, w};

/// Constantes de RPC copiadas aqui para não exigir a feature `Win32_System_Rpc`.
const RPC_C_AUTHN_WINNT: u32 = 10;
const RPC_C_AUTHZ_NONE: u32 = 0;
/// `WBEM_FLAG_CONNECT_USE_MAX_WAIT`: a conexão desiste após 2 minutos em vez de travar.
const CONECTAR_COM_ESPERA_MAXIMA: i32 = 0x80;

/// Quantos objetos são pedidos por chamada ao enumerador.
const LOTE: usize = 32;
/// Espera de cada chamada ao enumerador, em ms.
const ESPERA_LOTE_MS: i32 = 2000;
/// Tempo máximo sem receber nenhum objeto antes de desistir da consulta.
const ESPERA_SEM_RESPOSTA: Duration = Duration::from_secs(180);
/// Quantos elementos de um array viram texto.
const MAX_ELEMENTOS: usize = 64;
/// Trava de segurança das enumerações de propriedades e métodos.
const MAX_MEMBROS: usize = 16_384;

/// Propriedades e métodos de uma classe.
pub struct ClassInfo {
    /// O que a classe é, nas palavras do Windows e no idioma dele ("" se não diz).
    pub description: String,
    /// De quem ela herda ("" = de ninguém).
    pub parent: String,
    /// O componente do Windows que responde por ela ("" = só guardada no repositório).
    pub provider: String,
    /// Por nome.
    pub properties: Vec<Property>,
    /// Nome e descrição de cada método, por nome.
    pub methods: Vec<(String, String)>,
}

/// O que a definição da classe diz de uma propriedade.
#[derive(Default)]
pub struct Property {
    pub name: String,
    /// Tipo CIM ("string", "uint32", "datetime", "string[]"...).
    pub kind: String,
    pub description: String,
    /// Em inglês, como a classe a declara ("bytes", "Megahertz").
    pub units: String,
    /// É das que dizem de qual instância se fala.
    pub key: bool,
    /// Os valores que têm nome: (valor, nome).
    pub values: Vec<(String, String)>,
}

impl Property {
    /// O nome de um valor, se a classe lhe dá um.
    pub fn named(&self, value: &str) -> Option<&str> {
        self.values.iter().find(|(one, _)| one == value).map(|(_, name)| name.as_str())
    }
}

/// Junta os valores aos nomes. Sem a lista dos valores, eles são os números de ordem.
fn nomes_dos_valores(valores: Vec<String>, nomes: Vec<String>) -> Vec<(String, String)> {
    if valores.is_empty() {
        return nomes.into_iter().enumerate().map(|(i, nome)| (i.to_string(), nome)).collect();
    }
    if valores.len() != nomes.len() { Vec::new() } else { valores.into_iter().zip(nomes).collect() }
}

/// Executa uma consulta WQL. Cada instância vira uma lista de (propriedade,
/// valor em texto), sem as propriedades de sistema ("__...") e ordenada por
/// nome. `limit` = máximo de instâncias (0 = sem limite).
pub fn query(namespace: &str, wql: &str, limit: usize) -> Result<Vec<Vec<(String, String)>>, String> {
    const CTX: &str = "Não foi possível consultar o WMI";
    with_services(namespace, |servicos| {
        let enumerador = unsafe {
            servicos.ExecQuery(&BSTR::from("WQL"), &BSTR::from(wql), flags_enumeracao(), None)
        }
        .map_err(|e| erro(CTX, e.code()))?;
        let mut instancias = Vec::new();
        percorrer(&enumerador, limit, CTX, |objeto| {
            instancias.push(propriedades(objeto, true));
        })?;
        Ok(instancias)
    })
}

/// A consulta que a pessoa escreveu só lê? As três formas de perguntar da WQL; o resto (apagar,
/// gravar, chamar um método) não passa daqui.
pub fn only_reads(wql: &str) -> bool {
    let mut words = wql.trim_start().split(|c: char| !c.is_ascii_alphanumeric() && c != '*' && c != '_');
    let first = words.next().unwrap_or("");
    ["SELECT", "ASSOCIATORS", "REFERENCES"].iter().any(|verb| first.eq_ignore_ascii_case(verb)) && words.any(|word| !word.is_empty())
}

/// A classe de um "SELECT … FROM classe", para achar a definição dela.
pub fn class_of(wql: &str) -> Option<&str> {
    let mut words = wql.split_whitespace();
    words.next().filter(|word| word.eq_ignore_ascii_case("SELECT"))?;
    words.by_ref().find(|word| word.eq_ignore_ascii_case("FROM"))?;
    words.next().filter(|word| word.chars().all(|c| c.is_alphanumeric() || c == '_'))
}

/// Nomes das classes de um namespace, sem diferenciar maiúsculas na ordem.
/// `include_system` = inclui também as que começam com "__".
pub fn classes(namespace: &str, include_system: bool) -> Result<Vec<String>, String> {
    const CTX: &str = "Não foi possível listar as classes do WMI";
    with_services(namespace, |servicos| {
        // Superclasse vazia + flags sem WBEM_FLAG_SHALLOW = todas as classes.
        let enumerador =
            unsafe { servicos.CreateClassEnum(&BSTR::new(), flags_enumeracao(), None) }
                .map_err(|e| erro(CTX, e.code()))?;
        let mut nomes = Vec::new();
        percorrer(&enumerador, 0, CTX, |objeto| {
            let nome = texto_da_propriedade(objeto, w!("__CLASS"));
            if !nome.is_empty() && (include_system || !nome.starts_with("__")) {
                nomes.push(nome);
            }
        })?;
        ordenar(&mut nomes);
        nomes.dedup();
        Ok(nomes)
    })
}

/// Namespaces filhos de `parent` ("root" -> ["cimv2", "SecurityCenter2", ...]).
pub fn namespaces(parent: &str) -> Result<Vec<String>, String> {
    const CTX: &str = "Não foi possível listar os namespaces do WMI";
    with_services(parent, |servicos| {
        let enumerador = unsafe {
            servicos.ExecQuery(
                &BSTR::from("WQL"),
                &BSTR::from("SELECT Name FROM __NAMESPACE"),
                flags_enumeracao(),
                None,
            )
        }
        .map_err(|e| erro(CTX, e.code()))?;
        let mut nomes = Vec::new();
        percorrer(&enumerador, 0, CTX, |objeto| {
            let nome = texto_da_propriedade(objeto, w!("Name"));
            if !nome.is_empty() {
                nomes.push(nome);
            }
        })?;
        ordenar(&mut nomes);
        nomes.dedup();
        Ok(nomes)
    })
}

/// Definição de uma classe: propriedades com o tipo CIM e nomes dos métodos.
pub fn class_info(namespace: &str, class: &str) -> Result<ClassInfo, String> {
    let class = class.trim();
    let ctx = format!("Não foi possível obter a classe \"{class}\" do WMI");
    if class.is_empty() {
        // Caminho vazio faria o WMI devolver uma classe nova, em branco.
        return Err(format!("{ctx}: nome de classe vazio"));
    }
    with_services(namespace, |servicos| {
        let mut objeto: Option<IWbemClassObject> = None;
        unsafe {
            servicos.GetObject(
                &BSTR::from(class),
                // As descrições ficam à parte, por idioma: só vêm se pedidas.
                WBEM_FLAG_USE_AMENDED_QUALIFIERS,
                None,
                Some(&mut objeto),
                None,
            )
        }
        .map_err(|e| erro(&ctx, e.code()))?;
        let Some(objeto) = objeto else {
            return Err(format!("{ctx}: o WMI não devolveu a definição"));
        };
        let texto = |lista: Vec<String>| lista.into_iter().next().unwrap_or_default().trim().to_string();
        let properties = propriedades(&objeto, false)
            .into_iter()
            .map(|(name, kind)| {
                let nome = BSTR::from(&name);
                let conjunto = unsafe { objeto.GetPropertyQualifierSet(PCWSTR(nome.as_ptr())) }.ok();
                let ler = |qual: PCWSTR| conjunto.as_ref().map_or(Vec::new(), |conjunto| qualificador(conjunto, qual));
                Property { name, kind, description: texto(ler(w!("Description"))), units: texto(ler(w!("Units"))), key: ler(w!("key")).first().is_some_and(|text| text == "Sim"), values: nomes_dos_valores(ler(w!("ValueMap")), ler(w!("Values"))) }
            })
            .collect();
        let methods = metodos(&objeto)
            .into_iter()
            .map(|name| {
                let nome = BSTR::from(&name);
                let conjunto = unsafe { objeto.GetMethodQualifierSet(PCWSTR(nome.as_ptr())) }.ok();
                let description = conjunto.map_or(String::new(), |conjunto| texto(qualificador(&conjunto, w!("Description"))));
                (name, description)
            })
            .collect();
        let conjunto = unsafe { objeto.GetQualifierSet() }.ok();
        let ler = |qual: PCWSTR| conjunto.as_ref().map_or(String::new(), |conjunto| texto(qualificador(conjunto, qual)));
        let parent = texto_da_propriedade(&objeto, w!("__SUPERCLASS"));
        Ok(ClassInfo { description: ler(w!("Description")), parent, provider: ler(w!("provider")), properties, methods })
    })
}

/// A instância de uma classe, com a conexão aberta, para chamar métodos dela.
pub struct Object<'a> {
    servicos: &'a IWbemServices,
    classe: IWbemClassObject,
    caminho: BSTR,
}

/// Entrega a `f` a primeira instância da classe, de preferência uma com `prefer`
/// no nome; a conexão dura o que `f` durar. O erro é (ou termina com) o código do Windows.
pub fn with_object<T>(namespace: &str, class: &str, prefer: &str, f: impl FnOnce(&Object) -> T) -> Result<T, String> {
    with_services(namespace, |servicos| {
        let mut classe: Option<IWbemClassObject> = None;
        unsafe {
            servicos.GetObject(&BSTR::from(class), WBEM_GENERIC_FLAG_TYPE(0), None, Some(&mut classe), None)
        }
        .map_err(codigo)?;
        let enumerador = unsafe {
            servicos.ExecQuery(
                &BSTR::from("WQL"),
                &BSTR::from(format!("SELECT * FROM {class}")),
                flags_enumeracao(),
                None,
            )
        }
        .map_err(codigo)?;
        let mut caminho = String::new();
        percorrer(&enumerador, 0, "WMI", |objeto| {
            let este = texto_da_propriedade(objeto, w!("__RELPATH"));
            if caminho.is_empty() || (!caminho.contains(prefer) && este.contains(prefer)) {
                caminho = este;
            }
        })?;
        match classe {
            Some(classe) if !caminho.is_empty() => {
                Ok(f(&Object { servicos, classe, caminho: BSTR::from(caminho) }))
            }
            // Objeto não encontrado.
            _ => Err("0x80041002".to_string()),
        }
    })
}

/// Chama um método da própria classe, sem entradas, e devolve os objetos que vierem nas
/// saídas dele, como em `query`. O erro é o código do Windows.
pub fn answer(namespace: &str, class: &str, method: &str) -> Result<Vec<Vec<(String, String)>>, String> {
    with_services(namespace, |servicos| {
        let mut resposta: Option<IWbemClassObject> = None;
        unsafe { servicos.ExecMethod(&BSTR::from(class), &BSTR::from(method), WBEM_GENERIC_FLAG_TYPE(0), None, None, Some(&mut resposta), None) }.map_err(codigo)?;
        let resposta = resposta.ok_or("0x80041001")?;
        let mut achados = Vec::new();
        for (nome, _) in propriedades(&resposta, false) {
            let nome = BSTR::from(nome);
            let mut valor = Var::novo();
            if unsafe { resposta.Get(PCWSTR(nome.as_ptr()), 0, &mut valor.0, None, None) }.is_err() {
                continue;
            }
            // SAFETY: cada campo da união só é lido conforme o `vt`; quem toma o objeto conta mais uma referência.
            unsafe {
                let interno = &valor.0.Anonymous.Anonymous;
                if interno.vt == VT_UNKNOWN {
                    achados.extend(interno.Anonymous.punkVal.as_ref().and_then(|objeto| objeto.cast::<IWbemClassObject>().ok()));
                } else if interno.vt.0 == VT_ARRAY.0 | VT_UNKNOWN.0 && !interno.Anonymous.parray.is_null() {
                    let array = interno.Anonymous.parray;
                    for indice in SafeArrayGetLBound(array, 1).unwrap_or(0)..=SafeArrayGetUBound(array, 1).unwrap_or(-1) {
                        let mut objeto: Option<IUnknown> = None;
                        if SafeArrayGetElement(array, &indice, &mut objeto as *mut _ as *mut _).is_ok() {
                            achados.extend(objeto.and_then(|objeto| objeto.cast::<IWbemClassObject>().ok()));
                        }
                    }
                }
            }
        }
        Ok(achados.iter().map(|objeto| propriedades(objeto, true)).collect())
    })
}

/// O valor de um parâmetro de entrada.
pub enum Input<'a> {
    Number(u64),
    Bytes(&'a [u8]),
    /// Uma classe e as propriedades dela.
    Object(&'a str, &'a [(&'a str, Input<'a>)]),
}

/// O valor de um parâmetro de saída.
#[derive(Clone, Debug, PartialEq)]
pub enum Output {
    Number(u64),
    Bytes(Vec<u8>),
}

impl Object<'_> {
    /// Chama um método e devolve as saídas pedidas; "a.b" é a propriedade `b` do
    /// objeto que veio em `a`. O erro é o código do Windows.
    pub fn call(&self, method: &str, inputs: &[(&str, Input)], outputs: &[&str]) -> Result<Vec<Output>, String> {
        let method = BSTR::from(method);
        let mut assinatura: Option<IWbemClassObject> = None;
        let mut saida: Option<IWbemClassObject> = None;
        let mut resposta: Option<IWbemClassObject> = None;
        unsafe {
            self.classe
                .GetMethod(PCWSTR(method.as_ptr()), 0, &mut assinatura, &mut saida)
                .map_err(codigo)?;
            // Um método sem entradas não tem assinatura de entrada.
            let entrada = match assinatura {
                Some(assinatura) => Some(assinatura.SpawnInstance(0).map_err(codigo)?),
                None => None,
            };
            if let Some(entrada) = &entrada {
                self.preencher(entrada, inputs)?;
            }
            self.servicos
                .ExecMethod(
                    &self.caminho,
                    &method,
                    WBEM_GENERIC_FLAG_TYPE(0),
                    None,
                    entrada.as_ref(),
                    Some(&mut resposta),
                    None,
                )
                .map_err(codigo)?;
        }
        let resposta = resposta.ok_or("0x80041001")?;
        outputs
            .iter()
            .map(|caminho| saida_de(&resposta, caminho).ok_or_else(|| "0x80041001".to_string()))
            .collect()
    }

    /// Uma propriedade que serve de guichê: grava nela o pedido e lê a resposta
    /// no mesmo lugar.
    pub fn exchange(&self, property: &str, request: &[u8]) -> Result<Vec<u8>, String> {
        let abrir = || {
            let mut objeto: Option<IWbemClassObject> = None;
            unsafe { self.servicos.GetObject(&self.caminho, WBEM_GENERIC_FLAG_TYPE(0), None, Some(&mut objeto), None) }.map_err(codigo)?;
            objeto.ok_or_else(|| "0x80041002".to_string())
        };
        let objeto = abrir()?;
        self.preencher(&objeto, &[(property, Input::Bytes(request))])?;
        unsafe { self.servicos.PutInstance(&objeto, WBEM_GENERIC_FLAG_TYPE(WBEM_FLAG_UPDATE_ONLY.0), None, None) }.map_err(codigo)?;
        match saida_de(&abrir()?, property) {
            Some(Output::Bytes(bytes)) => Ok(bytes),
            _ => Err("0x80041001".to_string()),
        }
    }

    /// As instâncias de outra classe do mesmo namespace, como em `query`.
    pub fn rows(&self, class: &str) -> Result<Vec<Vec<(String, String)>>, String> {
        let consulta = BSTR::from(format!("SELECT * FROM {class}"));
        let enumerador = unsafe {
            self.servicos.ExecQuery(&BSTR::from("WQL"), &consulta, flags_enumeracao(), None)
        }
        .map_err(codigo)?;
        let mut linhas = Vec::new();
        percorrer(&enumerador, 0, "WMI", |objeto| linhas.push(propriedades(objeto, true)))?;
        Ok(linhas)
    }

    fn preencher(&self, objeto: &IWbemClassObject, valores: &[(&str, Input)]) -> Result<(), String> {
        for (nome, valor) in valores {
            let nome = BSTR::from(*nome);
            let nome = PCWSTR(nome.as_ptr());
            let valor = Var(match valor {
                Input::Number(numero) => {
                    let (mut atual, mut tipo) = (Var::novo(), 0i32);
                    unsafe { objeto.Get(nome, 0, &mut atual.0, Some(&mut tipo), None) }.map_err(codigo)?;
                    // Um inteiro de 64 bits viaja como texto; os menores, como
                    // VT_I4, menos o de 8 bits.
                    if tipo == CIM_UINT64.0 || tipo == CIM_SINT64.0 {
                        VARIANT::from(BSTR::from(numero.to_string()))
                    } else if tipo == CIM_UINT8.0 {
                        VARIANT::from(*numero as u8)
                    } else {
                        VARIANT::from(*numero as u32 as i32)
                    }
                }
                Input::Bytes(bytes) => {
                    unsafe { InitVariantFromBuffer(bytes.as_ptr().cast(), bytes.len() as u32) }.map_err(codigo)?
                }
                Input::Object(classe, propriedades) => {
                    let mut modelo: Option<IWbemClassObject> = None;
                    let novo = unsafe {
                        self.servicos
                            .GetObject(&BSTR::from(*classe), WBEM_GENERIC_FLAG_TYPE(0), None, Some(&mut modelo), None)
                            .map_err(codigo)?;
                        modelo.ok_or("0x80041002")?.SpawnInstance(0).map_err(codigo)?
                    };
                    self.preencher(&novo, propriedades)?;
                    VARIANT::from(novo.cast::<IUnknown>().map_err(codigo)?)
                }
            });
            unsafe { objeto.Put(nome, 0, &valor.0, 0) }.map_err(codigo)?;
        }
        Ok(())
    }
}

fn saida_de(objeto: &IWbemClassObject, caminho: &str) -> Option<Output> {
    let (nome, resto) = caminho.split_once('.').map_or((caminho, None), |(nome, resto)| (nome, Some(resto)));
    let nome = BSTR::from(nome);
    let (mut valor, mut tipo) = (Var::novo(), 0i32);
    unsafe { objeto.Get(PCWSTR(nome.as_ptr()), 0, &mut valor.0, Some(&mut tipo), None) }.ok()?;
    // SAFETY: cada campo da união só é lido conforme o `vt`.
    unsafe {
        let interno = &valor.0.Anonymous.Anonymous;
        if let Some(resto) = resto {
            if interno.vt != VT_UNKNOWN {
                return None;
            }
            return saida_de(&interno.Anonymous.punkVal.as_ref()?.cast().ok()?, resto);
        }
        if interno.vt.0 & VT_ARRAY.0 != 0 {
            // De uma lista de textos, quantos são.
            if interno.vt.0 & VT_TYPEMASK.0 == VT_BSTR.0 {
                return tamanho_do_array(interno.Anonymous.parray).map(Output::Number);
            }
            return (interno.vt.0 & VT_TYPEMASK.0 == VT_UI1.0).then(|| bytes_do_array(interno.Anonymous.parray)).flatten().map(Output::Bytes);
        }
    }
    texto_do_variant(&valor.0, tipo).parse().ok().map(Output::Number)
}

/// SAFETY: `array` deve ser nulo ou um SAFEARRAY válido.
unsafe fn tamanho_do_array(array: *mut SAFEARRAY) -> Option<u64> {
    unsafe {
        if array.is_null() || SafeArrayGetDim(array) != 1 {
            return None;
        }
        let (primeiro, ultimo) = (SafeArrayGetLBound(array, 1).ok()?, SafeArrayGetUBound(array, 1).ok()?);
        Some((i64::from(ultimo) - i64::from(primeiro) + 1).max(0) as u64)
    }
}

/// SAFETY: `array` deve ser nulo ou um SAFEARRAY válido de bytes.
unsafe fn bytes_do_array(array: *mut SAFEARRAY) -> Option<Vec<u8>> {
    unsafe {
        if array.is_null() || SafeArrayGetDim(array) != 1 {
            return None;
        }
        let (primeiro, ultimo) = (SafeArrayGetLBound(array, 1).ok()?, SafeArrayGetUBound(array, 1).ok()?);
        let total = (i64::from(ultimo) - i64::from(primeiro) + 1).max(0) as usize;
        let mut dados: *mut core::ffi::c_void = core::ptr::null_mut();
        SafeArrayAccessData(array, &mut dados).ok()?;
        let bytes = if dados.is_null() { Vec::new() } else { core::slice::from_raw_parts(dados as *const u8, total).to_vec() };
        let _ = SafeArrayUnaccessData(array);
        Some(bytes)
    }
}

fn codigo(e: windows::core::Error) -> String {
    format!("0x{:08X}", e.code().0 as u32)
}

// ---------------------------------------------------------------- COM e conexão

/// Inicialização do COM nesta thread; só desfaz o que ela mesma fez.
struct Com {
    desfazer: bool,
}

impl Com {
    fn iniciar() -> Result<Com, String> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_ok() {
            // S_OK ou S_FALSE: os dois pedem um CoUninitialize correspondente.
            Ok(Com { desfazer: true })
        } else if hr == RPC_E_CHANGED_MODE {
            // A thread já tem COM em outro modelo (STA): serve, e não é nosso para desfazer.
            Ok(Com { desfazer: false })
        } else {
            Err(erro("Não foi possível iniciar o COM", hr))
        }
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.desfazer {
            unsafe { CoUninitialize() };
        }
    }
}

/// Faz o proxy agir com a identidade do chamador (exigido por vários provedores).
/// Recebe a própria interface que será chamada: o ajuste vale por interface, e
/// um QueryInterface para IUnknown ajustaria só o IUnknown. Feito por proxy, não
/// depende do CoInitializeSecurity do processo (que o programa pode ter chamado
/// com outros valores, ou nem chamado) e por isso este módulo não o chama.
fn ajustar_proxy<P: Param<IUnknown>>(proxy: P) -> windows::core::Result<()> {
    unsafe {
        CoSetProxyBlanket(
            proxy,
            RPC_C_AUTHN_WINNT,
            RPC_C_AUTHZ_NONE,
            PCWSTR::null(),
            RPC_C_AUTHN_LEVEL_CALL,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
        )
    }
}

/// Aceita "root\cimv2", "ROOT/CIMV2", "\\.\root\cimv2"; vazio vira "root".
fn normalizar_namespace(namespace: &str) -> String {
    let limpo = namespace.trim().replace('/', "\\");
    let mut resto = limpo.as_str();
    if let Some(sem_maquina) = resto.strip_prefix("\\\\.\\") {
        resto = sem_maquina;
    }
    let resto = resto.trim_matches('\\');
    if resto.is_empty() { "root".to_string() } else { resto.to_string() }
}

/// Inicia o COM, conecta ao namespace e entrega os serviços a `f`. Tudo o que
/// `f` criou é liberado antes do CoUninitialize.
fn with_services<T>(
    namespace: &str,
    f: impl FnOnce(&IWbemServices) -> Result<T, String>,
) -> Result<T, String> {
    // Declarado primeiro para ser destruído por último.
    let _com = Com::iniciar()?;

    let caminho = normalizar_namespace(namespace);
    let localizador: IWbemLocator =
        unsafe { CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER) }
            .map_err(|e| erro("Não foi possível criar o localizador do WMI", e.code()))?;
    let vazio = BSTR::new();
    let servicos = unsafe {
        localizador.ConnectServer(
            &BSTR::from(caminho.as_str()),
            &vazio,
            &vazio,
            &vazio,
            CONECTAR_COM_ESPERA_MAXIMA,
            &vazio,
            None,
        )
    }
    .map_err(|e| {
        erro(&format!("Não foi possível conectar ao namespace WMI \"{caminho}\""), e.code())
    })?;
    // Sem o ajuste ainda vale a segurança padrão do processo; uma recusa aparece na consulta.
    let _ = ajustar_proxy(&servicos);
    f(&servicos)
}

// ------------------------------------------------------------------ enumeração

/// Só para frente e sem esperar o resultado inteiro: o WMI entrega aos poucos.
fn flags_enumeracao() -> WBEM_GENERIC_FLAG_TYPE {
    WBEM_GENERIC_FLAG_TYPE(WBEM_FLAG_FORWARD_ONLY.0 | WBEM_FLAG_RETURN_IMMEDIATELY.0)
}

/// Chama `f` para cada objeto, parando em `limite` (0 = sem limite). Os erros
/// da própria consulta (classe inexistente etc.) só aparecem aqui, no Next.
fn percorrer(
    enumerador: &IEnumWbemClassObject,
    limite: usize,
    ctx: &str,
    mut f: impl FnMut(&IWbemClassObject),
) -> Result<(), String> {
    // O enumerador é outro proxy; se não aceitar o ajuste, vale o padrão do processo.
    let _ = ajustar_proxy(enumerador);

    let mut vistos = 0usize;
    let mut ultimo = Instant::now();
    loop {
        let pedir = if limite == 0 { LOTE } else { LOTE.min(limite - vistos) };
        if pedir == 0 {
            return Ok(());
        }
        let mut lote: Vec<Option<IWbemClassObject>> = Vec::new();
        lote.resize_with(pedir, || None);
        let mut devolvidos = 0u32;
        let hr = unsafe { enumerador.Next(ESPERA_LOTE_MS, &mut lote, &mut devolvidos) };
        if hr.is_err() {
            // O WMI deixa um objeto de erro pendurado na thread; retirá-lo o libera
            // enquanto o COM ainda está de pé (os outros erros o wrapper já retira).
            drop(unsafe { GetErrorInfo(0) });
            return Err(erro(ctx, hr));
        }
        let devolvidos = (devolvidos as usize).min(pedir);
        for objeto in lote.iter().take(devolvidos).flatten() {
            f(objeto);
            vistos += 1;
        }
        if devolvidos > 0 {
            ultimo = Instant::now();
        }
        if hr.0 == WBEM_S_TIMEDOUT.0 {
            // O lote não encheu a tempo: tenta de novo, até o provedor ser dado como travado.
            if ultimo.elapsed() > ESPERA_SEM_RESPOSTA {
                return Err(format!("{ctx}: o WMI demorou demais para responder"));
            }
        } else if hr.0 != 0 {
            // WBEM_S_FALSE: veio menos do que o pedido, acabou.
            return Ok(());
        }
    }
}

// ------------------------------------------------------- propriedades e métodos

/// VARIANT que se limpa sozinho.
struct Var(VARIANT);

impl Var {
    fn novo() -> Var {
        Var(VARIANT::default())
    }
}

impl Drop for Var {
    fn drop(&mut self) {
        unsafe {
            let _ = VariantClear(&mut self.0);
        }
    }
}

/// Propriedades que não são de sistema, por nome. `valores` = true devolve o
/// valor em texto; false devolve o nome do tipo CIM.
fn propriedades(objeto: &IWbemClassObject, valores: bool) -> Vec<(String, String)> {
    let mut lista = Vec::new();
    if unsafe { objeto.BeginEnumeration(WBEM_FLAG_NONSYSTEM_ONLY.0) }.is_err() {
        return lista;
    }
    for _ in 0..MAX_MEMBROS {
        let mut nome = BSTR::new();
        let mut valor = Var::novo();
        let mut tipo = 0i32;
        let mut origem = 0i32;
        if unsafe { objeto.Next(0, &mut nome, &mut valor.0, &mut tipo, &mut origem) }.is_err() {
            break;
        }
        // No fim vem WBEM_S_NO_MORE_DATA, que o wrapper do crate não distingue de
        // S_OK; o sinal que resta é o nome não ter sido preenchido.
        if nome.is_empty() {
            break;
        }
        let nome_texto = String::from_utf16_lossy(&nome);
        if nome_texto.starts_with("__") {
            continue;
        }
        let texto = if valores {
            texto_do_variant(&valor.0, tipo)
        } else {
            nome_do_tipo(objeto, &nome, tipo)
        };
        lista.push((nome_texto, texto));
    }
    unsafe {
        let _ = objeto.EndEnumeration();
    }
    lista.sort_by(|a, b| comparar(&a.0, &b.0));
    lista
}

/// Nomes dos métodos da classe (próprios e herdados), por nome.
fn metodos(objeto: &IWbemClassObject) -> Vec<String> {
    let mut lista = Vec::new();
    if unsafe { objeto.BeginMethodEnumeration(0) }.is_err() {
        return lista;
    }
    for _ in 0..MAX_MEMBROS {
        let mut nome = BSTR::new();
        let mut entrada: Option<IWbemClassObject> = None;
        let mut saida: Option<IWbemClassObject> = None;
        if unsafe { objeto.NextMethod(0, &mut nome, &mut entrada, &mut saida) }.is_err() {
            break;
        }
        if nome.is_empty() {
            break;
        }
        lista.push(String::from_utf16_lossy(&nome));
    }
    unsafe {
        let _ = objeto.EndMethodEnumeration();
    }
    ordenar(&mut lista);
    lista
}

/// Lê uma propriedade pelo nome (inclusive de sistema) já como texto.
fn texto_da_propriedade(objeto: &IWbemClassObject, nome: PCWSTR) -> String {
    let mut valor = Var::novo();
    let mut tipo = 0i32;
    match unsafe { objeto.Get(nome, 0, &mut valor.0, Some(&mut tipo), None) } {
        Ok(()) => texto_do_variant(&valor.0, tipo),
        Err(_) => String::new(),
    }
}

/// Nome do tipo CIM de uma propriedade: "uint32", "string[]", "ref:Classe"...
fn nome_do_tipo(objeto: &IWbemClassObject, propriedade: &BSTR, tipo: i32) -> String {
    let base = tipo & !CIM_FLAG_ARRAY.0;
    let mut nome = match base {
        x if x == CIM_SINT8.0 => "sint8",
        x if x == CIM_UINT8.0 => "uint8",
        x if x == CIM_SINT16.0 => "sint16",
        x if x == CIM_UINT16.0 => "uint16",
        x if x == CIM_SINT32.0 => "sint32",
        x if x == CIM_UINT32.0 => "uint32",
        x if x == CIM_SINT64.0 => "sint64",
        x if x == CIM_UINT64.0 => "uint64",
        x if x == CIM_REAL32.0 => "real32",
        x if x == CIM_REAL64.0 => "real64",
        x if x == CIM_BOOLEAN.0 => "boolean",
        x if x == CIM_STRING.0 => "string",
        x if x == CIM_DATETIME.0 => "datetime",
        x if x == CIM_REFERENCE.0 => "ref",
        x if x == CIM_CHAR16.0 => "char16",
        x if x == CIM_OBJECT.0 => "object",
        _ => "",
    }
    .to_string();
    if nome.is_empty() {
        nome = format!("tipo {base}");
    }
    // Referências e objetos embutidos dizem a classe no qualificador CIMTYPE.
    if base == CIM_REFERENCE.0 || base == CIM_OBJECT.0 {
        let detalhado = qualificador_cimtype(objeto, propriedade);
        if !detalhado.is_empty() {
            nome = detalhado;
        }
    }
    if tipo & CIM_FLAG_ARRAY.0 != 0 {
        nome.push_str("[]");
    }
    nome
}

/// Texto do qualificador CIMTYPE ("ref:Win32_Process", "object:__ACE"), ou vazio.
fn qualificador_cimtype(objeto: &IWbemClassObject, propriedade: &BSTR) -> String {
    let Ok(qualificadores) =
        (unsafe { objeto.GetPropertyQualifierSet(PCWSTR(propriedade.as_ptr())) })
    else {
        return String::new();
    };
    qualificador(&qualificadores, w!("CIMTYPE")).into_iter().next().unwrap_or_default()
}

/// Um qualificador: um texto, ou os de uma lista (inteira).
fn qualificador(conjunto: &IWbemQualifierSet, nome: PCWSTR) -> Vec<String> {
    let mut valor = Var::novo();
    let mut origem = 0i32;
    if unsafe { conjunto.Get(nome, 0, &mut valor.0, &mut origem) }.is_err() {
        return Vec::new();
    }
    // SAFETY: a união é lida conforme o `vt`; o vetor vive enquanto `valor` viver.
    unsafe {
        let interno = &valor.0.Anonymous.Anonymous;
        if interno.vt.0 != VT_ARRAY.0 | VT_BSTR.0 {
            let texto = texto_do_variant(&valor.0, CIM_STRING.0);
            return if texto.is_empty() { Vec::new() } else { vec![texto] };
        }
        textos_do_array(interno.Anonymous.parray)
    }
}

/// SAFETY: `array` deve ser nulo ou um SAFEARRAY válido de BSTR.
unsafe fn textos_do_array(array: *mut SAFEARRAY) -> Vec<String> {
    unsafe {
        if array.is_null() || SafeArrayGetDim(array) != 1 {
            return Vec::new();
        }
        let (Ok(primeiro), Ok(ultimo)) = (SafeArrayGetLBound(array, 1), SafeArrayGetUBound(array, 1)) else { return Vec::new() };
        let total = (i64::from(ultimo) - i64::from(primeiro) + 1).max(0) as usize;
        let mut dados: *mut core::ffi::c_void = core::ptr::null_mut();
        if total == 0 || SafeArrayAccessData(array, &mut dados).is_err() || dados.is_null() {
            return Vec::new();
        }
        let lista = (0..total.min(MAX_MEMBROS)).map(|i| texto_do_elemento(dados, i, VT_BSTR.0, 0)).collect();
        let _ = SafeArrayUnaccessData(array);
        lista
    }
}

// ------------------------------------------------------------ VARIANT -> texto

fn sim_nao(valor: bool) -> String {
    if valor { "Sim" } else { "Não" }.to_string()
}

/// char16 legível vira o próprio caractere; o resto fica como número.
fn texto_char16(codigo: u16) -> String {
    match char::from_u32(u32::from(codigo)) {
        Some(c) if !c.is_control() => c.to_string(),
        _ => codigo.to_string(),
    }
}

/// Valor como texto. `cim` é o tipo CIM da propriedade: o WMI entrega uint32
/// dentro de VT_I4 e char16 dentro de VT_I2, e sem ele o sinal sairia errado.
fn texto_do_variant(variant: &VARIANT, cim: i32) -> String {
    let base = cim & !CIM_FLAG_ARRAY.0;
    // SAFETY: `vt` é sempre válido; cada campo da união só é lido conforme o `vt`.
    unsafe {
        let interno = &variant.Anonymous.Anonymous;
        let vt = interno.vt;
        let dado = &interno.Anonymous;
        if vt.0 & VT_ARRAY.0 != 0 {
            return texto_do_array(dado.parray, vt.0 & VT_TYPEMASK.0, base);
        }
        match vt {
            VT_EMPTY | VT_NULL => String::new(),
            VT_BSTR => String::from_utf16_lossy(&dado.bstrVal),
            VT_BOOL => sim_nao(dado.boolVal.0 != 0),
            VT_I4 | VT_INT => {
                if base == CIM_UINT32.0 {
                    (dado.lVal as u32).to_string()
                } else {
                    dado.lVal.to_string()
                }
            }
            VT_I2 => {
                if base == CIM_CHAR16.0 {
                    texto_char16(dado.iVal as u16)
                } else if base == CIM_UINT16.0 {
                    (dado.iVal as u16).to_string()
                } else {
                    dado.iVal.to_string()
                }
            }
            VT_UI1 => dado.bVal.to_string(),
            VT_I1 => dado.cVal.to_string(),
            VT_UI2 => dado.uiVal.to_string(),
            VT_UI4 | VT_UINT => dado.ulVal.to_string(),
            VT_I8 => dado.llVal.to_string(),
            VT_UI8 => dado.ullVal.to_string(),
            VT_R4 => dado.fltVal.to_string(),
            VT_R8 => dado.dblVal.to_string(),
            VT_UNKNOWN | VT_DISPATCH => "(objeto)".to_string(),
            outro => format!("(tipo {})", outro.0),
        }
    }
}

/// Elementos de um SAFEARRAY de uma dimensão, separados por ", ".
///
/// SAFETY: `array` deve ser nulo ou um SAFEARRAY válido cujo tipo de elemento é `vt`.
unsafe fn texto_do_array(array: *mut SAFEARRAY, vt: u16, cim: i32) -> String {
    if array.is_null() {
        return String::new();
    }
    unsafe {
        if SafeArrayGetDim(array) != 1 {
            return "(matriz)".to_string();
        }
        let (Ok(primeiro), Ok(ultimo)) = (SafeArrayGetLBound(array, 1), SafeArrayGetUBound(array, 1))
        else {
            return String::new();
        };
        let total = (i64::from(ultimo) - i64::from(primeiro) + 1).max(0) as usize;
        if total == 0 {
            return String::new();
        }
        let mut dados: *mut core::ffi::c_void = core::ptr::null_mut();
        if SafeArrayAccessData(array, &mut dados).is_err() || dados.is_null() {
            return String::new();
        }
        let mostrar = total.min(MAX_ELEMENTOS);
        let mut partes: Vec<String> = Vec::with_capacity(mostrar + 1);
        for i in 0..mostrar {
            partes.push(texto_do_elemento(dados, i, vt, cim));
        }
        let _ = SafeArrayUnaccessData(array);
        if total > mostrar {
            partes.push("…".to_string());
        }
        partes.join(", ")
    }
}

/// Elemento `i` do bloco de dados de um SAFEARRAY cujo tipo de elemento é `vt`.
///
/// SAFETY: `dados` deve vir de SafeArrayAccessData e `i` estar dentro do array.
unsafe fn texto_do_elemento(dados: *mut core::ffi::c_void, i: usize, vt: u16, cim: i32) -> String {
    unsafe {
        match vt {
            x if x == VT_BSTR.0 => {
                // BSTR é um ponteiro transparente: lê-se emprestado, sem tomar posse.
                let texto = &*(dados as *const BSTR).add(i);
                String::from_utf16_lossy(texto)
            }
            x if x == VT_BOOL.0 => sim_nao(*(dados as *const i16).add(i) != 0),
            x if x == VT_I4.0 || x == VT_INT.0 => {
                let valor = *(dados as *const i32).add(i);
                if cim == CIM_UINT32.0 { (valor as u32).to_string() } else { valor.to_string() }
            }
            x if x == VT_I2.0 => {
                let valor = *(dados as *const i16).add(i);
                if cim == CIM_CHAR16.0 {
                    texto_char16(valor as u16)
                } else if cim == CIM_UINT16.0 {
                    (valor as u16).to_string()
                } else {
                    valor.to_string()
                }
            }
            x if x == VT_UI1.0 => (*(dados as *const u8).add(i)).to_string(),
            x if x == VT_I1.0 => (*(dados as *const i8).add(i)).to_string(),
            x if x == VT_UI2.0 => (*(dados as *const u16).add(i)).to_string(),
            x if x == VT_UI4.0 || x == VT_UINT.0 => (*(dados as *const u32).add(i)).to_string(),
            x if x == VT_I8.0 => (*(dados as *const i64).add(i)).to_string(),
            x if x == VT_UI8.0 => (*(dados as *const u64).add(i)).to_string(),
            x if x == VT_R4.0 => (*(dados as *const f32).add(i)).to_string(),
            x if x == VT_R8.0 => (*(dados as *const f64).add(i)).to_string(),
            x if x == VT_UNKNOWN.0 || x == VT_DISPATCH.0 => "(objeto)".to_string(),
            _ => "?".to_string(),
        }
    }
}

// ----------------------------------------------------------- ordenação e erros

fn comparar(a: &str, b: &str) -> std::cmp::Ordering {
    a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| a.cmp(b))
}

fn ordenar(nomes: &mut [String]) {
    nomes.sort_by(|a, b| comparar(a, b));
}

/// Monta "contexto: motivo (0xXXXXXXXX)"; sem motivo conhecido, "contexto (0xXXXXXXXX)".
fn erro(contexto: &str, hr: HRESULT) -> String {
    let codigo = hr.0 as u32;
    let motivo = match codigo {
        0x8004_1001 => "falha geral do WMI",
        0x8004_1002 => "objeto não encontrado",
        0x8004_1003 | 0x8007_0005 => "acesso negado",
        0x8004_1004 => "falha no provedor",
        0x8004_1005 => "tipo incompatível",
        0x8004_1006 | 0x8007_000E => "memória insuficiente",
        0x8004_1008 | 0x8007_0057 => "parâmetro inválido",
        0x8004_1009 => "recurso indisponível",
        0x8004_100C => "operação não suportada",
        0x8004_100E => "namespace inválido",
        0x8004_1010 => "classe inválida",
        0x8004_1011 => "provedor não encontrado",
        0x8004_1013 => "falha ao carregar o provedor",
        0x8004_1014 => "falha ao iniciar o WMI",
        0x8004_1015 => "falha de transporte",
        0x8004_1017 => "consulta inválida",
        0x8004_1018 => "linguagem de consulta inválida",
        0x8004_1024 => "o provedor não suporta a operação",
        0x8004_1032 => "chamada cancelada",
        0x8004_1033 => "o WMI está sendo encerrado",
        0x8004_103A => "caminho de objeto inválido",
        0x8004_1045 => "o WMI está ocupado demais",
        0x8004_1058 => "consulta com erro de sintaxe",
        0x8004_1062 => "privilégio necessário ausente",
        0x8004_1069 => "tempo esgotado",
        0x8004_106C => "cota do WMI excedida",
        0x8007_06BA => "serviço do WMI indisponível",
        0x8007_0422 => "serviço do WMI desativado",
        _ => "",
    };
    if motivo.is_empty() {
        format!("{contexto} (0x{codigo:08X})")
    } else {
        format!("{contexto}: {motivo} (0x{codigo:08X})")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chamar_um_metodo() {
        let resposta = with_object("root\\cimv2", "Win32_Process", "", |processo| {
            assert!(processo.call("NaoExiste", &[], &["ReturnValue"]).is_err());
            assert!(processo.rows("Win32_OperatingSystem").is_ok_and(|linhas| linhas.len() == 1));
            processo.call("GetOwner", &[], &["ReturnValue"])
        })
        .unwrap();
        assert!(matches!(resposta.as_deref(), Ok([Output::Number(_)])), "{resposta:?}");
        assert!(with_object("root\\cimv2", "ClasseQueNaoExiste", "", |_| ()).is_err());
    }

    #[test]
    fn consulta_da_pessoa() {
        for reads in ["SELECT * FROM Win32_Process", "  select Name from Win32_Service where State='Running'", "ASSOCIATORS OF {Win32_LogicalDisk.DeviceID='C:'}", "references of {Win32_Service.Name='Dhcp'}"] {
            assert!(only_reads(reads), "{reads}");
        }
        for other in ["", "SELECT", "SELECTED x", "DELETE FROM Win32_Process", "UPDATE x", "Win32_Process.Create('x')", "; SELECT * FROM x"] {
            assert!(!only_reads(other), "{other}");
        }
        assert_eq!(class_of("select Name, State from Win32_Service where x"), Some("Win32_Service"));
        assert_eq!(class_of("ASSOCIATORS OF {Win32_LogicalDisk.DeviceID='C:'}"), None);
        assert_eq!(class_of("SELECT * FROM"), None);
        assert!(query("root\\cimv2", "SELECT Name FROM Win32_OperatingSystem", 10).is_ok_and(|rows| rows.len() == 1));
    }

    #[test]
    fn bytes_de_ida_e_volta() {
        let bytes: Vec<u8> = (0..=200).collect();
        let valor = Var(unsafe { InitVariantFromBuffer(bytes.as_ptr().cast(), bytes.len() as u32) }.unwrap());
        // SAFETY: a função acima cria um VT_ARRAY | VT_UI1.
        let interno = unsafe { &valor.0.Anonymous.Anonymous };
        assert_eq!(interno.vt.0, VT_ARRAY.0 | VT_UI1.0);
        assert_eq!(unsafe { bytes_do_array(interno.Anonymous.parray) }, Some(bytes));
    }
}
