// MPRIS (org.mpris.MediaPlayer2): клавиши мультимедиа, playerctl и музыка в шелле yami управляют
// плеером. Соединение zbus — в своей нити: команды с шины уходят в цикл событий как `Fx`, свойства
// читаются из снимка под мьютексом. Снимок обновляет `App::pump` по событиям mpv, без опроса;
// PropertiesChanged и Seeked отправляет та же нить — окно шину не ждёт.

use crate::play::{Fx, P};
use calloop::channel::Sender;
use std::collections::HashMap;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use zbus::zvariant::{ObjectPath, Value};

const PATH: &str = "/org/mpris/MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const NAME: &str = "org.mpris.MediaPlayer2.yami_play";
const RATES: (f64, f64) = (0.25, 4.0);

/// то, что видно на шине (без позиции: она меняется на каждом кадре и сигналом не ходит)
#[derive(Clone, PartialEq)]
struct St {
    status: &'static str,
    idx: usize,
    count: usize,
    title: String,
    artist: String,
    /// мкс
    len: i64,
    volume: f64,
    rate: f64,
}

impl St {
    fn of(p: &P) -> St {
        let status = if p.list.is_empty() || p.err.is_some() || !p.loaded {
            "Stopped"
        } else if p.paused {
            "Paused"
        } else {
            "Playing"
        };
        St { status, idx: p.idx, count: p.list.len(), title: p.name(), artist: p.artist.clone(), len: (p.dur * 1e6) as i64, volume: p.volume / 100.0, rate: p.speed }
    }

    fn track(&self) -> ObjectPath<'static> {
        ObjectPath::try_from(format!("/org/yami/play/track/{}", self.idx)).unwrap_or_else(|_| ObjectPath::from_static_str_unchecked("/org/mpris/MediaPlayer2/TrackList/NoTrack"))
    }

    fn metadata(&self) -> HashMap<&'static str, Value<'static>> {
        let mut m = HashMap::from([("mpris:trackid", Value::from(self.track())), ("xesam:title", Value::from(self.title.clone()))]);
        if self.len > 0 {
            m.insert("mpris:length", Value::from(self.len));
        }
        if !self.artist.is_empty() {
            m.insert("xesam:artist", Value::from(vec![self.artist.clone()]));
        }
        m
    }

    fn value(&self, k: &str) -> Value<'static> {
        match k {
            "PlaybackStatus" => Value::from(self.status),
            "Metadata" => Value::from(self.metadata()),
            "Volume" => Value::from(self.volume),
            "Rate" => Value::from(self.rate),
            "CanGoNext" => Value::from(self.idx + 1 < self.count),
            "CanGoPrevious" => Value::from(self.idx > 0),
            _ => Value::from(self.len > 0),
        }
    }
}

struct Shared {
    st: St,
    /// мкс
    pos: i64,
}

enum Sig {
    Changed(Vec<&'static str>),
    Seeked(i64),
}

/// сторона окна: снимок для шины и сигналы об изменениях
pub struct Mpris {
    sh: Arc<Mutex<Shared>>,
    sig: mpsc::Sender<Sig>,
    last: St,
}

/// шина недоступна — плеер работает и без неё: сигналы просто некому отправить
pub fn spawn(p: &P, tx: Sender<Fx>) -> Mpris {
    let st = St::of(p);
    let sh = Arc::new(Mutex::new(Shared { st: st.clone(), pos: 0 }));
    let (sig, rx) = mpsc::channel::<Sig>();
    let shared = sh.clone();
    let _ = std::thread::Builder::new().name("mpris".into()).spawn(move || {
        let Ok(c) = zbus::blocking::Connection::session() else { return };
        let srv = c.object_server();
        if srv.at(PATH, Root { tx: tx.clone() }).is_err() || srv.at(PATH, Player { sh: shared.clone(), tx }).is_err() {
            return;
        }
        drop(srv);
        // второе окно — со своим именем, как велит MPRIS: …yami_play.instance<pid>
        use zbus::fdo::{RequestNameFlags, RequestNameReply};
        if !matches!(c.request_name_with_flags(NAME, RequestNameFlags::DoNotQueue.into()), Ok(RequestNameReply::PrimaryOwner)) {
            let _ = c.request_name(format!("{NAME}.instance{}", std::process::id()));
        }
        for s in rx {
            let _ = match s {
                Sig::Changed(keys) => {
                    let Ok(g) = shared.lock() else { return };
                    let props: HashMap<&str, Value> = keys.into_iter().map(|k| (k, g.st.value(k))).collect();
                    drop(g);
                    c.emit_signal(None::<&str>, PATH, "org.freedesktop.DBus.Properties", "PropertiesChanged", &(PLAYER, props, Vec::<&str>::new()))
                }
                Sig::Seeked(us) => c.emit_signal(None::<&str>, PATH, PLAYER, "Seeked", &(us,)),
            };
        }
    });
    Mpris { sh, sig, last: st }
}

impl Mpris {
    /// после событий mpv: свежая позиция, а изменившееся — сигналом
    pub fn sync(&mut self, p: &P) {
        let st = St::of(p);
        let changed = st != self.last;
        if let Ok(mut g) = self.sh.lock() {
            g.pos = (p.pos * 1e6) as i64;
            if changed {
                g.st = st.clone();
            }
        }
        if !changed {
            return;
        }
        let (a, b) = (&self.last, &st);
        let mut keys = vec![];
        if a.status != b.status {
            keys.push("PlaybackStatus");
        }
        if a.idx != b.idx || a.title != b.title || a.artist != b.artist || a.len != b.len {
            keys.extend(["Metadata", "CanSeek"]);
        }
        if a.idx != b.idx || a.count != b.count {
            keys.extend(["CanGoNext", "CanGoPrevious"]);
        }
        if a.volume != b.volume {
            keys.push("Volume");
        }
        if a.rate != b.rate {
            keys.push("Rate");
        }
        self.last = st;
        let _ = self.sig.send(Sig::Changed(keys));
    }

    /// перемотка закончилась (своя, с клавиш или с шины): позиция скачком — слушатели сверят часы
    pub fn seeked(&self, pos: f64) {
        let _ = self.sig.send(Sig::Seeked((pos * 1e6) as i64));
    }
}

fn cmd(a: &[&str]) -> Fx {
    Fx::Cmd(a.iter().map(|s| s.to_string()).collect())
}

struct Root {
    tx: Sender<Fx>,
}

#[zbus::interface(name = "org.mpris.MediaPlayer2")]
impl Root {
    fn raise(&self) {}
    fn quit(&self) {
        let _ = self.tx.send(Fx::Close);
    }
    #[zbus(property)]
    fn can_quit(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn can_raise(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn has_track_list(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn identity(&self) -> &str {
        "yami-play"
    }
    #[zbus(property)]
    fn desktop_entry(&self) -> &str {
        "yami-play"
    }
    #[zbus(property)]
    fn supported_uri_schemes(&self) -> Vec<String> {
        vec![]
    }
    #[zbus(property)]
    fn supported_mime_types(&self) -> Vec<String> {
        vec![]
    }
}

struct Player {
    sh: Arc<Mutex<Shared>>,
    tx: Sender<Fx>,
}

impl Player {
    fn st(&self) -> St {
        self.sh.lock().map(|g| g.st.clone()).unwrap_or_else(|e| e.into_inner().st.clone())
    }
    fn send(&self, f: Fx) {
        let _ = self.tx.send(f);
    }
}

#[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
impl Player {
    fn play_pause(&self) {
        self.send(cmd(&["cycle", "pause"]));
    }
    fn play(&self) {
        self.send(Fx::Set("pause", "no".into()));
    }
    fn pause(&self) {
        self.send(Fx::Set("pause", "yes".into()));
    }
    /// «стоп» — пауза в начале файла: список и окно остаются
    fn stop(&self) {
        self.send(Fx::Set("pause", "yes".into()));
        self.send(cmd(&["seek", "0", "absolute"]));
    }
    fn next(&self) {
        self.send(cmd(&["playlist-next"]));
    }
    fn previous(&self) {
        self.send(cmd(&["playlist-prev"]));
    }
    /// сдвиг в мкс
    fn seek(&self, offset: i64) {
        self.send(cmd(&["seek", &format!("{:.6}", offset as f64 / 1e6), "relative+exact"]));
    }
    /// чужой трек (уже сменился) и позиция за концом — не трогаем, как велит MPRIS
    fn set_position(&self, track_id: ObjectPath<'_>, position: i64) {
        let st = self.st();
        if track_id.as_str() != st.track().as_str() || position < 0 || (st.len > 0 && position > st.len) {
            return;
        }
        self.send(cmd(&["seek", &format!("{:.6}", position as f64 / 1e6), "absolute+exact"]));
    }

    #[zbus(property)]
    fn playback_status(&self) -> &'static str {
        self.st().status
    }
    #[zbus(property)]
    fn metadata(&self) -> HashMap<&'static str, Value<'static>> {
        self.st().metadata()
    }
    #[zbus(property(emits_changed_signal = "false"))]
    fn position(&self) -> i64 {
        self.sh.lock().map(|g| g.pos).unwrap_or(0)
    }
    #[zbus(property)]
    fn volume(&self) -> f64 {
        self.st().volume
    }
    #[zbus(property)]
    fn set_volume(&mut self, v: f64) {
        self.send(Fx::Set("volume", format!("{}", (v * 100.0).clamp(0.0, 130.0).round())));
    }
    #[zbus(property)]
    fn rate(&self) -> f64 {
        self.st().rate
    }
    #[zbus(property)]
    fn set_rate(&mut self, r: f64) {
        // 0 по MPRIS — пауза, а не скорость
        if r <= 0.0 {
            self.send(Fx::Set("pause", "yes".into()));
        } else {
            self.send(Fx::Set("speed", format!("{}", r.clamp(RATES.0, RATES.1))));
        }
    }
    #[zbus(property)]
    fn minimum_rate(&self) -> f64 {
        RATES.0
    }
    #[zbus(property)]
    fn maximum_rate(&self) -> f64 {
        RATES.1
    }
    #[zbus(property)]
    fn can_go_next(&self) -> bool {
        let st = self.st();
        st.idx + 1 < st.count
    }
    #[zbus(property)]
    fn can_go_previous(&self) -> bool {
        self.st().idx > 0
    }
    #[zbus(property)]
    fn can_play(&self) -> bool {
        self.st().count > 0
    }
    #[zbus(property)]
    fn can_pause(&self) -> bool {
        self.st().count > 0
    }
    #[zbus(property)]
    fn can_seek(&self) -> bool {
        self.st().len > 0
    }
    #[zbus(property)]
    fn can_control(&self) -> bool {
        true
    }
}
