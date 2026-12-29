//! LPdesk "Sempre attivo": tiene sveglio il PC e aperti i programmi scelti.
//!
//! Gira come processo a parte (`LPdesk.exe --sempre-attivo`), senza finestra.
//! La schermata Flutter e questo processo si parlano solo tramite file JSON:
//! - configurazione locale: `%APPDATA%\LPdesk\sempre-attivo.json`
//! - cartella condivisa fra i PC (es. Google Drive): `LPdesk - Sempre attivo\`
//!   con `stato-<PC>.json`, `comando-<PC>.json` e `principale.json`.
//! Dai file condivisi si accettano solo i comandi "riavvia" e "disattiva":
//! percorsi e programmi da avviare si leggono sempre e solo dalla configurazione locale.

use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const PASSO: u64 = 5;
const CONTROLLO: u64 = 30;
const BATTITO: u64 = 180;
const PAUSA_SOSPENSIONE: u64 = 180;
const AVVIO_BREVE: u64 = 60;
const BLOCCO_MAX: u64 = 300;
const RIAVVII_ORA: usize = 5;
const INATTIVO: u64 = 600;
const BATTERIA_MAX: u64 = 1800;

fn adesso() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn leggi(p: &Path) -> Option<Value> {
    let t = fs::read_to_string(p).ok()?;
    serde_json::from_str(t.trim_start_matches('\u{feff}')).ok()
}

fn scrivi(p: &Path, v: &Value) -> bool {
    if let Some(d) = p.parent() {
        let _ = fs::create_dir_all(d);
    }
    let tmp = p.with_extension("tmp");
    fs::write(&tmp, serde_json::to_vec_pretty(v).unwrap_or_default()).is_ok()
        && fs::rename(&tmp, p).is_ok()
}

fn dir_locale() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("LPdesk")
}

pub fn file_config() -> PathBuf {
    dir_locale().join("sempre-attivo.json")
}

fn nome_pc() -> String {
    pulisci_nome(&std::env::var("COMPUTERNAME").unwrap_or_else(|_| "PC".to_owned()))
}

fn pulisci_nome(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric() || *c == '-' || *c == '_')
        .collect::<String>()
        .to_uppercase()
}

#[derive(Clone, Debug, PartialEq)]
struct Programma {
    nome: String,
    exe: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Config {
    attivo: bool,
    cartella: String,
    etichetta: String,
    minuti: u64,
    programmi: Vec<Programma>,
}

impl Config {
    fn da(v: &Value) -> Self {
        let testo = |v: &Value, k: &str| v[k].as_str().unwrap_or("").trim().to_owned();
        Config {
            attivo: v["attivo"].as_bool().unwrap_or(false),
            cartella: testo(v, "cartella"),
            etichetta: testo(v, "etichetta"),
            minuti: v["minuti"].as_u64().unwrap_or(15).clamp(5, 240),
            programmi: v["programmi"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|x| Programma {
                            nome: testo(x, "nome"),
                            exe: testo(x, "exe"),
                        })
                        .filter(|p| p.exe.to_lowercase().ends_with(".exe"))
                        .collect()
                })
                .unwrap_or_default(),
        }
    }
    fn condivisa(&self) -> PathBuf {
        if self.cartella.is_empty() {
            dir_locale().join("condivisa")
        } else {
            Path::new(&self.cartella).join("LPdesk - Sempre attivo")
        }
    }
}

/// Decide se questo PC deve far lavorare i programmi.
/// `ascolto_da`: da quando questo PC osserva senza interruzioni (avvio o risveglio).
fn devo_lavorare(
    io: &str,
    principale: Option<&str>,
    stato: Option<&Value>,
    ascolto_da: u64,
    ora: u64,
    soglia: u64,
) -> bool {
    match principale {
        None => true,
        Some(p) if p == io => true,
        Some(_) => {
            if stato.map(|s| s["attivo"] == json!(false)).unwrap_or(false) {
                return true;
            }
            let ultimo = stato.and_then(|s| s["ora"].as_u64()).unwrap_or(0);
            ora.saturating_sub(ultimo.max(ascolto_da)) > soglia
        }
    }
}

/// `tasklist /FO CSV /NH`: nome dell'eseguibile (minuscolo) e PID.
fn processi_da_csv(t: &str) -> Vec<(String, u32)> {
    t.lines()
        .filter_map(|r| {
            let mut c = r.trim().trim_matches('"').split("\",\"");
            Some((c.next()?.to_lowercase(), c.next()?.parse().ok()?))
        })
        .collect()
}

/// Da `powercfg /qh`: gli ultimi due valori esadecimali sono corrente e batteria.
fn valore_ac(t: &str) -> Option<u32> {
    let v: Vec<u32> = t
        .split_whitespace()
        .filter_map(|p| u32::from_str_radix(p.strip_prefix("0x")?, 16).ok())
        .collect();
    if v.len() < 2 {
        return None;
    }
    Some(v[v.len() - 2])
}

#[derive(Default)]
struct Seguito {
    avvii: Vec<u64>,
    ultimo_avvio: u64,
    visto: bool,
    mio: bool,
    fermo: bool,
    bloccato_da: u64,
    stato: &'static str,
}

#[derive(Debug, PartialEq)]
enum Mossa {
    Niente,
    Avvia,
    Forza,
}

impl Seguito {
    fn valuta(&mut self, in_corso: bool, bloccato: bool, ora: u64) -> Mossa {
        if in_corso {
            self.visto = true;
            if !bloccato {
                self.bloccato_da = 0;
                self.stato = "attivo";
                return Mossa::Niente;
            }
            if self.bloccato_da == 0 {
                self.bloccato_da = ora;
            }
            self.stato = "non risponde";
            if ora.saturating_sub(self.bloccato_da) >= BLOCCO_MAX && self.posso(ora) {
                self.bloccato_da = 0;
                return Mossa::Forza;
            }
            return Mossa::Niente;
        }
        self.bloccato_da = 0;
        if self.fermo {
            return Mossa::Niente;
        }
        // Avviato da noi ma mai comparso: insistere aprirebbe finestre a ripetizione.
        if self.ultimo_avvio > 0 && !self.visto {
            if ora.saturating_sub(self.ultimo_avvio) >= AVVIO_BREVE {
                self.fermo = true;
                self.stato = "da verificare";
            }
            return Mossa::Niente;
        }
        if !self.posso(ora) {
            self.stato = "da verificare";
            return Mossa::Niente;
        }
        Mossa::Avvia
    }
    fn posso(&mut self, ora: u64) -> bool {
        self.avvii.retain(|t| ora.saturating_sub(*t) < 3600);
        self.avvii.len() < RIAVVII_ORA
    }
    fn avviato(&mut self, ora: u64, riuscito: bool) {
        self.avvii.push(ora);
        self.ultimo_avvio = ora;
        self.visto = false;
        self.mio = riuscito;
        self.fermo = !riuscito;
        self.stato = if riuscito { "in avvio" } else { "non trovato" };
    }
}

fn comando_valido(v: &Value, ultimo: u64, ora: u64) -> Option<(String, u64)> {
    let t = v["ora"].as_u64()?;
    let a = v["azione"].as_str()?;
    if t <= ultimo || ora.saturating_sub(t) > 3600 || t > ora + 600 {
        return None;
    }
    matches!(a, "riavvia" | "disattiva").then(|| (a.to_owned(), t))
}

/// Ultimo aggiornamento dei dati di un programma, se il suo file è nella cartella condivisa.
fn segnale(cartella: &str, nome: &str) -> u64 {
    let n = nome.to_lowercase();
    let f = if n.contains("lexagenda") {
        "LexAgenda - posta.json"
    } else if n.contains("lpfatture") {
        "LPfatture - dati.json"
    } else {
        return 0;
    };
    if cartella.is_empty() {
        return 0;
    }
    let c = Path::new(cartella);
    [c.to_path_buf(), c.join("LexAgenda"), c.join("LPfatture")]
        .iter()
        .filter_map(|d| fs::metadata(d.join(f)).ok()?.modified().ok())
        .filter_map(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .max()
        .unwrap_or(0)
}

fn nome_exe(exe: &str) -> String {
    exe.rsplit(|c| c == '\\' || c == '/')
        .next()
        .unwrap_or("")
        .to_lowercase()
}

fn silenzioso(prog: &str, args: &[&str]) -> Option<String> {
    let mut c = Command::new(prog);
    c.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    let o = c.output().ok()?;
    o.status
        .success()
        .then(|| String::from_utf8_lossy(&o.stdout).into_owned())
}

fn avvia(exe: &str) -> bool {
    let p = Path::new(exe);
    if !p.is_file() {
        return false;
    }
    let mut c = Command::new(p);
    if let Some(d) = p.parent() {
        c.current_dir(d);
    }
    c.spawn().is_ok()
}

#[cfg(windows)]
mod so {
    use std::collections::HashSet;
    type Handle = *mut std::ffi::c_void;
    #[repr(C)]
    struct LastInput {
        size: u32,
        time: u32,
    }
    #[repr(C)]
    #[derive(Default)]
    struct Alimentazione {
        ac: u8,
        flag: u8,
        percento: u8,
        riservato: u8,
        tempo: u32,
        tempo_pieno: u32,
    }
    #[link(name = "user32")]
    extern "system" {
        fn EnumWindows(f: extern "system" fn(Handle, isize) -> i32, l: isize) -> i32;
        fn IsHungAppWindow(h: Handle) -> i32;
        fn IsWindowVisible(h: Handle) -> i32;
        fn GetWindowThreadProcessId(h: Handle, pid: *mut u32) -> u32;
        fn GetLastInputInfo(l: *mut LastInput) -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn SetThreadExecutionState(f: u32) -> u32;
        fn GetSystemPowerStatus(s: *mut Alimentazione) -> i32;
        fn GetTickCount() -> u32;
    }
    extern "system" fn visita(h: Handle, l: isize) -> i32 {
        unsafe {
            if IsWindowVisible(h) != 0 && IsHungAppWindow(h) != 0 {
                let mut pid = 0;
                GetWindowThreadProcessId(h, &mut pid);
                (*(l as *mut HashSet<u32>)).insert(pid);
            }
        }
        1
    }
    pub fn bloccati() -> HashSet<u32> {
        let mut s = HashSet::new();
        unsafe { EnumWindows(visita, &mut s as *mut _ as isize) };
        s
    }
    pub fn inattivo_da() -> u64 {
        let mut l = LastInput { size: 8, time: 0 };
        unsafe {
            if GetLastInputInfo(&mut l) == 0 {
                return 0;
            }
            (GetTickCount().wrapping_sub(l.time) / 1000) as u64
        }
    }
    /// (in carica, percentuale batteria)
    pub fn corrente() -> (bool, u8) {
        let mut s = Alimentazione::default();
        unsafe { GetSystemPowerStatus(&mut s) };
        (s.ac != 0, s.percento)
    }
    /// Impedisce la sospensione; lo schermo può comunque spegnersi.
    pub fn sveglio(si: bool) {
        unsafe { SetThreadExecutionState(if si { 0x8000_0001 } else { 0x8000_0000 }) };
    }
}

#[cfg(not(windows))]
mod so {
    use std::collections::HashSet;
    pub fn bloccati() -> HashSet<u32> {
        HashSet::new()
    }
    pub fn inattivo_da() -> u64 {
        0
    }
    pub fn corrente() -> (bool, u8) {
        (true, 100)
    }
    pub fn sveglio(_: bool) {}
}

fn file_coperchio() -> PathBuf {
    dir_locale().join("sempre-attivo-coperchio.json")
}

fn imposta_coperchio(v: u32) -> bool {
    let v = v.to_string();
    silenzioso(
        "powercfg",
        &["/setacvalueindex", "SCHEME_CURRENT", "SUB_BUTTONS", "LIDACTION", &v],
    )
    .is_some()
        && silenzioso("powercfg", &["/setactive", "SCHEME_CURRENT"]).is_some()
}

/// Coperchio chiuso = nessuna azione, solo quando il PC è in carica.
/// Il valore di prima si conserva per rimetterlo alla disattivazione.
fn coperchio(attivo: bool) {
    let f = file_coperchio();
    if attivo {
        if f.exists() {
            return;
        }
        let prima = silenzioso(
            "powercfg",
            &["/qh", "SCHEME_CURRENT", "SUB_BUTTONS", "LIDACTION"],
        )
        .and_then(|t| valore_ac(&t));
        if let Some(v) = prima {
            if v != 0 && scrivi(&f, &json!({ "ac": v })) {
                imposta_coperchio(0);
            }
        }
    } else if let Some(v) = leggi(&f).and_then(|v| v["ac"].as_u64()) {
        if imposta_coperchio(v as u32) {
            let _ = fs::remove_file(&f);
        }
    }
}

fn avvio_automatico(si: bool) {
    const K: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
    const N: &str = "LPdeskSempreAttivo";
    if si {
        if let Ok(e) = std::env::current_exe() {
            let d = format!("\"{}\" --sempre-attivo", e.to_string_lossy());
            silenzioso("reg", &["add", K, "/v", N, "/t", "REG_SZ", "/d", &d, "/f"]);
        }
    } else {
        silenzioso("reg", &["delete", K, "/v", N, "/f"]);
    }
}

fn blocco_unico() -> Option<fs::File> {
    let _ = fs::create_dir_all(dir_locale());
    let mut o = fs::OpenOptions::new();
    o.write(true).create(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        o.share_mode(0);
    }
    o.open(dir_locale().join("sempre-attivo.lock")).ok()
}

/// Da chiamare all'apertura di LPdesk: rimette in moto il controllo se era attivo.
pub fn assicura() {
    if leggi(&file_config()).map(|v| Config::da(&v).attivo) == Some(true) {
        if let Ok(e) = std::env::current_exe() {
            let _ = Command::new(e).arg("--sempre-attivo").spawn();
        }
    }
}

fn leggi_principale(cond: &Path) -> Option<String> {
    leggi(&cond.join("principale.json"))
        .and_then(|v| v["pc"].as_str().map(pulisci_nome))
        .filter(|s| !s.is_empty())
}

pub fn esegui(id: impl Fn() -> String) {
    let Some(_blocco) = blocco_unico() else {
        return;
    };
    let io = nome_pc();
    let mut cfg = leggi(&file_config()).map(|v| Config::da(&v)).unwrap_or_default();
    if cfg.attivo {
        avvio_automatico(true);
        coperchio(true);
    }
    let mut seguiti: HashMap<String, Seguito> = HashMap::new();
    let mut ascolto_da = adesso();
    let mut ultimo_passo = ascolto_da;
    let mut ultimo_controllo = 0;
    let mut ultimo_battito = 0;
    let mut ultimo_stato = String::new();
    let mut batteria_da = 0;
    // I comandi arrivati prima dell'avvio non valgono più.
    let mut ultimo_comando = ascolto_da;

    while cfg.attivo {
        let ora = adesso();
        if ora.saturating_sub(ultimo_passo) > PAUSA_SOSPENSIONE {
            ascolto_da = ora;
        }
        ultimo_passo = ora;
        let cond = cfg.condivisa();

        let mut riavvia = false;
        if let Some((a, t)) = leggi(&cond.join(format!("comando-{io}.json")))
            .and_then(|v| comando_valido(&v, ultimo_comando, ora))
        {
            ultimo_comando = t;
            if a == "disattiva" {
                let mut v = leggi(&file_config()).unwrap_or_else(|| json!({}));
                v["attivo"] = json!(false);
                scrivi(&file_config(), &v);
                break;
            }
            riavvia = true;
        }

        if riavvia || ora.saturating_sub(ultimo_controllo) >= CONTROLLO {
            ultimo_controllo = ora;
            let (in_carica, percento) = so::corrente();
            if in_carica {
                batteria_da = 0;
            } else if batteria_da == 0 {
                batteria_da = ora;
            }
            let sveglio =
                in_carica || (percento > 20 && ora.saturating_sub(batteria_da) < BATTERIA_MAX);
            so::sveglio(sveglio);

            let principale = leggi_principale(&cond);
            let stato_p = principale
                .as_ref()
                .and_then(|p| leggi(&cond.join(format!("stato-{p}.json"))));
            let lavoro = devo_lavorare(
                &io,
                principale.as_deref(),
                stato_p.as_ref(),
                ascolto_da,
                ora,
                cfg.minuti * 60,
            );

            if let Some(t) = silenzioso("tasklist", &["/FO", "CSV", "/NH"]) {
                let proc = processi_da_csv(&t);
                let fermi = so::bloccati();
                for p in &cfg.programmi {
                    let n = nome_exe(&p.exe);
                    let pid: HashSet<u32> =
                        proc.iter().filter(|x| x.0 == n).map(|x| x.1).collect();
                    let s = seguiti.entry(n.clone()).or_default();
                    if lavoro {
                        let mut m = s.valuta(!pid.is_empty(), !pid.is_disjoint(&fermi), ora);
                        if riavvia {
                            *s = Seguito::default();
                            m = if pid.is_empty() { Mossa::Avvia } else { Mossa::Forza };
                        }
                        if m == Mossa::Forza {
                            chiudi(&n, riavvia);
                        }
                        if m != Mossa::Niente {
                            s.avviato(ora, avvia(&p.exe));
                        }
                    } else {
                        // Riserva: chiude solo ciò che ha aperto lei e solo se nessuno usa il PC.
                        if s.mio && !pid.is_empty() && so::inattivo_da() >= INATTIVO {
                            silenzioso("taskkill", &["/IM", &n]);
                        }
                        if pid.is_empty() {
                            *s = Seguito::default();
                        }
                        s.stato = if pid.is_empty() { "in attesa" } else { "aperto" };
                    }
                }
            }

            let programmi: Vec<Value> = cfg
                .programmi
                .iter()
                .map(|p| {
                    let s = seguiti.get(&nome_exe(&p.exe));
                    json!({
                        "nome": p.nome,
                        "stato": s.map(|s| s.stato).unwrap_or(""),
                        "dati": segnale(&cfg.cartella, &p.nome),
                    })
                })
                .collect();
            let corpo = json!({
                "attivo": true, "nome": cfg.etichetta, "lavora": lavoro, "in_carica": in_carica,
                "minuti": cfg.minuti, "programmi": programmi,
            });
            let firma = corpo.to_string();
            if firma != ultimo_stato || ora.saturating_sub(ultimo_battito) >= BATTITO {
                let mut v = corpo;
                v["pc"] = json!(io);
                v["ora"] = json!(ora);
                v["id"] = json!(id());
                if scrivi(&cond.join(format!("stato-{io}.json")), &v) {
                    ultimo_stato = firma;
                    ultimo_battito = ora;
                }
            }
        }

        std::thread::sleep(Duration::from_secs(PASSO));
        // Se il file è momentaneamente illeggibile si tiene la configurazione che c'è.
        if let Some(v) = leggi(&file_config()) {
            cfg = Config::da(&v);
        }
    }

    so::sveglio(false);
    avvio_automatico(false);
    coperchio(false);
    let f = cfg.condivisa().join(format!("stato-{io}.json"));
    if let Some(mut v) = leggi(&f) {
        v["attivo"] = json!(false);
        v["lavora"] = json!(false);
        v["ora"] = json!(adesso());
        scrivi(&f, &v);
    }
}

/// Prima chiede la chiusura normale (così il programma salva), poi forza se serve.
fn chiudi(nome: &str, con_calma: bool) {
    if con_calma {
        silenzioso("taskkill", &["/IM", nome]);
        for _ in 0..10 {
            std::thread::sleep(Duration::from_secs(1));
            let ancora = silenzioso("tasklist", &["/FO", "CSV", "/NH"])
                .map(|t| processi_da_csv(&t).iter().any(|x| x.0 == nome))
                .unwrap_or(false);
            if !ancora {
                return;
            }
        }
    }
    silenzioso("taskkill", &["/F", "/IM", nome]);
    std::thread::sleep(Duration::from_secs(2));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn principale_e_riserva() {
        let s = json!({"ora": 1000, "attivo": true});
        assert!(devo_lavorare("A", None, None, 0, 5000, 900));
        assert!(devo_lavorare("A", Some("A"), None, 0, 5000, 900));
        assert!(!devo_lavorare("B", Some("A"), Some(&s), 0, 1900, 900));
        assert!(devo_lavorare("B", Some("A"), Some(&s), 0, 1901, 900));
        // appena risvegliata la riserva aspetta comunque la soglia intera
        assert!(!devo_lavorare("B", Some("A"), Some(&s), 9000, 9100, 900));
        assert!(devo_lavorare("B", Some("A"), None, 0, 901, 900));
        // orologio dell'altro PC avanti
        assert!(!devo_lavorare("B", Some("A"), Some(&s), 0, 500, 900));
        let off = json!({"ora": 1000, "attivo": false});
        assert!(devo_lavorare("B", Some("A"), Some(&off), 1000, 1001, 900));
    }

    #[test]
    fn riavvii_senza_ripetizioni() {
        let mut s = Seguito::default();
        assert_eq!(s.valuta(false, false, 100), Mossa::Avvia);
        s.avviato(100, true);
        assert_eq!(s.valuta(false, false, 130), Mossa::Niente);
        assert_eq!(s.valuta(false, false, 160), Mossa::Niente);
        assert_eq!(s.stato, "da verificare");
        assert_eq!(s.valuta(false, false, 9999), Mossa::Niente);

        let mut s = Seguito::default();
        let mut n = 0;
        for k in 0..20 {
            let t = 1000 + k * 60;
            if s.valuta(false, false, t) == Mossa::Avvia {
                s.avviato(t, true);
                n += 1;
            }
            s.valuta(true, false, t + 30);
        }
        assert_eq!(n, RIAVVII_ORA);
    }

    #[test]
    fn programma_bloccato() {
        let mut s = Seguito::default();
        assert_eq!(s.valuta(true, true, 1000), Mossa::Niente);
        assert_eq!(s.valuta(true, false, 1200), Mossa::Niente);
        assert_eq!(s.valuta(true, true, 1300), Mossa::Niente);
        assert_eq!(s.valuta(true, true, 1599), Mossa::Niente);
        assert_eq!(s.valuta(true, true, 1600), Mossa::Forza);
    }

    #[test]
    fn comandi() {
        let c = |a: &str, t: u64| json!({"azione": a, "ora": t});
        assert!(comando_valido(&c("riavvia", 100), 50, 120).is_some());
        assert!(comando_valido(&c("riavvia", 100), 100, 120).is_none());
        assert!(comando_valido(&c("riavvia", 100), 50, 5000).is_none());
        assert!(comando_valido(&c("cancella", 100), 50, 120).is_none());
    }

    #[test]
    fn letture() {
        let t = "\"LexAgenda.exe\",\"4312\",\"Console\",\"1\",\"85.120 K\"\r\n\"System\",\"4\",\"Services\",\"0\",\"1 K\"\r\n";
        assert_eq!(
            processi_da_csv(t),
            vec![("lexagenda.exe".into(), 4312), ("system".into(), 4)]
        );
        let q = "Indice impostazione possibile: 003\n Indice impostazione corrente alternata: 0x00000001\n Indice corrente continua: 0x00000002\n";
        assert_eq!(valore_ac(q), Some(1));
        assert_eq!(valore_ac("errore"), None);
        assert_eq!(nome_exe(r"C:\A b\LexAgenda.exe"), "lexagenda.exe");
        let c = Config::da(&json!({"attivo": true, "programmi": [{"nome":"x","exe":"a.bat"},{"nome":"y","exe":"C:\\y.EXE"}]}));
        assert_eq!((c.programmi.len(), c.minuti), (1, 15));
    }
}
