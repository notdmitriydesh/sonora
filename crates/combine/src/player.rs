//! The combined player: one engine per source, and the track on whichever of them has it.
//!
//! Every id the app sees is the catalogue's. A load looks the track up in the catalogue, finds
//! it on the first source that has it and hands that source's own id to its engine. The
//! engine's events come back with the catalogue's id put in place of the source's.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use anyhow::Result;
use async_trait::async_trait;
use music::{
    MusicApi, Offer, PlaybackConfig, PlaybackEvent, PlaybackEvents, PlaybackFactory, Player,
    Spectrum,
};
use tokio::runtime::{Builder, Handle, Runtime};
use tokio::sync::mpsc;

use crate::config::Config;
use crate::matching;

/// One service the sound can come from.
pub struct Lane {
    /// The service's slug, which `combine.json` names it by.
    pub id: &'static str,
    pub api: Arc<dyn MusicApi>,
    pub playback: Arc<dyn PlaybackFactory>,
    pub qualities: &'static [Offer],
}

pub struct Factory {
    catalogue: Arc<dyn MusicApi>,
    lanes: Vec<Lane>,
}

impl Factory {
    pub fn new(catalogue: Arc<dyn MusicApi>, lanes: Vec<Lane>) -> Self {
        Self { catalogue, lanes }
    }
}

impl PlaybackFactory for Factory {
    fn start(&self, config: PlaybackConfig) -> (Box<dyn Player>, Box<dyn PlaybackEvents>) {
        let (tx, rx) = mpsc::unbounded_channel();
        // The engines run on threads of their own, but looking a track up needs a runtime, and
        // this one is not guaranteed to be called from inside one.
        let runtime = Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("combine: cannot build the lookup runtime");
        let (players, streams): (Vec<_>, Vec<_>) = self
            .lanes
            .iter()
            .map(|lane| lane.playback.start(config.clone()))
            .unzip();
        let inner = Arc::new(Inner {
            catalogue: self.catalogue.clone(),
            ids: self.lanes.iter().map(|lane| lane.id).collect(),
            apis: self.lanes.iter().map(|lane| lane.api.clone()).collect(),
            players,
            tx,
            state: Mutex::default(),
            handle: runtime.handle().clone(),
            runtime: Mutex::new(Some(runtime)),
        });
        for (lane, events) in streams.into_iter().enumerate() {
            inner
                .handle
                .spawn(forward(Arc::downgrade(&inner), lane, events));
        }
        (Box::new(Combined(inner)), Box::new(Events(rx)))
    }

    fn qualities(&self) -> Option<&'static [Offer]> {
        self.lanes.first().map(|lane| lane.qualities)
    }
}

/// Carries one engine's events to the app until either end is gone.
async fn forward(inner: Weak<Inner>, lane: usize, mut events: Box<dyn PlaybackEvents>) {
    while let Some(event) = events.next().await {
        let Some(inner) = inner.upgrade() else { break };
        inner.receive(lane, event);
    }
}

/// What the app listens to: the events of whichever engines are playing.
struct Events(mpsc::UnboundedReceiver<PlaybackEvent>);

#[async_trait]
impl PlaybackEvents for Events {
    async fn next(&mut self) -> Option<PlaybackEvent> {
        self.0.recv().await
    }
}

#[derive(Default)]
struct State {
    /// Bumped by every load, so a lookup that finishes after a newer load gives up.
    epoch: u64,
    /// The lane the current track plays from.
    active: usize,
    /// The catalogue id of a lane's own track id.
    names: HashMap<(usize, String), String>,
    /// A lane's own id for a catalogue id, or `None` once the lane is known not to have it.
    found: HashMap<(usize, String), Option<String>>,
    /// What was last loaded, to start again on the next lane.
    current: Option<Current>,
}

struct Current {
    id: String,
    at: Duration,
    paused: bool,
}

struct Inner {
    catalogue: Arc<dyn MusicApi>,
    ids: Vec<&'static str>,
    apis: Vec<Arc<dyn MusicApi>>,
    players: Vec<Box<dyn Player>>,
    tx: mpsc::UnboundedSender<PlaybackEvent>,
    state: Mutex<State>,
    handle: Handle,
    runtime: Mutex<Option<Runtime>>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        // The last owner may be a task on this very runtime, which a plain drop would panic on.
        let runtime = self.runtime.get_mut().unwrap_or_else(PoisonError::into_inner);
        if let Some(runtime) = runtime.take() {
            runtime.shutdown_background();
        }
    }
}

impl Inner {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The lanes that are on, in the order `combine.json` asks for them now.
    fn order(&self) -> Vec<usize> {
        Config::load()
            .order()
            .into_iter()
            .filter_map(|id| self.ids.iter().position(|lane| *lane == id))
            .collect()
    }

    fn active(&self) -> Option<&dyn Player> {
        let lane = self.state().active;
        self.players.get(lane).map(|player| &**player)
    }

    /// Finds `id` on `lane`, asking its service once and remembering the answer.
    async fn resolve(&self, lane: usize, id: &str) -> Option<String> {
        let key = (lane, id.to_owned());
        if let Some(known) = self.state().found.get(&key) {
            return known.clone();
        }
        let track = self.catalogue.track(id).await.ok()?;
        let hits = self
            .apis
            .get(lane)?
            .search(&format!("{} {}", track.artists, track.name))
            .await
            .ok()?;
        let found = matching::best(&track, &hits);
        if let Some(own) = &found {
            self.state()
                .names
                .insert((lane, own.clone()), id.to_owned());
        }
        self.state().found.insert(key, found.clone());
        found
    }

    /// Loads catalogue track `id` on the first lane from `from` that has it. Only a fresh load,
    /// from the first lane, replaces what the next lane would start over with.
    fn begin(self: &Arc<Self>, id: String, at: Duration, paused: bool, seamless: bool, from: usize) {
        let epoch = {
            let mut state = self.state();
            if from == 0 {
                state.epoch += 1;
                state.current = Some(Current {
                    id: id.clone(),
                    at,
                    paused,
                });
            }
            state.epoch
        };
        let order = self.order();
        let inner = self.clone();
        self.handle.spawn(async move {
            for &lane in order.iter().skip(from) {
                let Some(own) = inner.resolve(lane, &id).await else {
                    continue;
                };
                {
                    let mut state = inner.state();
                    if state.epoch != epoch {
                        return;
                    }
                    state.active = lane;
                }
                let loaded = match paused {
                    true => inner.players[lane].load_paused_at(&own, at),
                    false => inner.players[lane].load(&own, at, seamless),
                };
                match loaded {
                    Ok(()) => return,
                    Err(error) => log::warn!("combine: lane {lane} cannot load {id}: {error:#}"),
                }
            }
            if inner.state().epoch == epoch {
                let _ = inner.tx.send(PlaybackEvent::Unavailable {
                    id: Some(id),
                    timed_out: false,
                });
            }
        });
    }

    /// Passes an engine's event on under the catalogue's ids. A track a lane cannot play is
    /// tried on the next lane instead of being reported.
    fn receive(self: &Arc<Self>, lane: usize, event: PlaybackEvent) {
        if let PlaybackEvent::Unavailable { id: Some(own), .. } = &event {
            let retry = {
                let state = self.state();
                let id = state.names.get(&(lane, own.clone()));
                state
                    .current
                    .as_ref()
                    .filter(|current| Some(&current.id) == id)
                    .map(|current| (current.id.clone(), current.at, current.paused))
            };
            let order = self.order();
            if let Some((id, at, paused)) = retry
                && let Some(position) = order.iter().position(|&other| other == lane)
                && position + 1 < order.len()
            {
                self.begin(id, at, paused, false, position + 1);
                return;
            }
        }
        let event = {
            let state = self.state();
            translate(event, |own| state.names.get(&(lane, own.to_owned())).cloned())
        };
        let _ = self.tx.send(event);
    }
}

/// `event` with every track id `rename` knows put in place of the one it carries.
fn translate(
    event: PlaybackEvent,
    rename: impl Fn(&str) -> Option<String>,
) -> PlaybackEvent {
    use PlaybackEvent as E;
    let swap = |id: Option<String>| id.map(|id| rename(&id).unwrap_or(id));
    match event {
        E::Loading { id, at } => E::Loading { id: swap(id), at },
        E::Playing { id, at } => E::Playing { id: swap(id), at },
        E::Paused { id, at } => E::Paused { id: swap(id), at },
        E::Position { id, at } => E::Position { id: swap(id), at },
        E::Seeked { id, at } => E::Seeked { id: swap(id), at },
        E::Length { id, duration } => E::Length {
            id: swap(id),
            duration,
        },
        E::Downloaded { id } => E::Downloaded { id: swap(id) },
        E::Ended { id } => E::Ended { id: swap(id) },
        E::SteppedBack { id } => E::SteppedBack { id: swap(id) },
        E::Unavailable { id, timed_out } => E::Unavailable {
            id: swap(id),
            timed_out,
        },
        E::Throttled { id } => E::Throttled { id: swap(id) },
        E::OutputChanged { heard } => E::OutputChanged {
            heard: heard.map(|(id, at)| (rename(&id).unwrap_or(id), at)),
        },
        E::Signal { id, track } => E::Signal {
            id: rename(&id).unwrap_or(id),
            track,
        },
        other @ (E::Refused | E::Gated | E::Blocked) => other,
    }
}

struct Combined(Arc<Inner>);

impl Player for Combined {
    fn load(&self, track_id: &str, at: Duration, seamless: bool) -> Result<()> {
        self.0.begin(track_id.to_owned(), at, false, seamless, 0);
        Ok(())
    }

    fn load_paused_at(&self, track_id: &str, at: Duration) -> Result<()> {
        self.0.begin(track_id.to_owned(), at, true, false, 0);
        Ok(())
    }

    fn preload(&self, track_id: &str, segue: bool) -> Result<()> {
        let inner = self.0.clone();
        let id = track_id.to_owned();
        self.0.handle.spawn(async move {
            for lane in inner.order() {
                if let Some(own) = inner.resolve(lane, &id).await
                    && inner.players[lane].preload(&own, segue).is_ok()
                {
                    return;
                }
            }
        });
        Ok(())
    }

    fn unline(&self) {
        self.0.players.iter().for_each(|player| player.unline());
    }

    fn play(&self) {
        if let Some(player) = self.0.active() {
            player.play();
        }
    }

    fn pause(&self) {
        if let Some(player) = self.0.active() {
            player.pause();
        }
    }

    fn seek(&self, position: Duration) {
        if let Some(player) = self.0.active() {
            player.seek(position);
        }
    }

    fn set_gain(&self, gain: f32) {
        self.0.players.iter().for_each(|player| player.set_gain(gain));
    }

    fn spectrum(&self) -> Option<Spectrum> {
        self.0.active().and_then(|player| player.spectrum())
    }
}
