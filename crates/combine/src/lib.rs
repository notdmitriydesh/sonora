//! Combine: one service's catalogue and library, played from whichever other service has the
//! track. The first source that finds a match plays it, and the next one takes over when it
//! cannot. Every source plays on its own account and plan, so nothing here changes what a
//! service lets its listener hear.

mod config;
mod matching;
mod player;

pub use crate::config::apply_proxy;

use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;
use music::{
    Capabilities, InputSource, MusicProvider, PromptSink, ProviderSession, SignIn, WebSignIn,
    link::Linked,
};

use crate::config::{Config, SOUND};
use crate::player::{Factory, Lane};

/// A provider whose library comes from the service `combine.json` names and whose sound comes
/// from the others it turns on, in its order.
pub struct CombineProvider {
    catalogue: Arc<dyn MusicProvider>,
    candidates: Vec<Arc<dyn MusicProvider>>,
}

impl CombineProvider {
    /// `candidates` are the services the file may name. The library comes from the one it picks,
    /// or from `fallback` when it names none of them.
    pub fn new(fallback: Arc<dyn MusicProvider>, candidates: Vec<Arc<dyn MusicProvider>>) -> Self {
        let wanted = Config::load().library();
        let catalogue = candidates
            .iter()
            .find(|candidate| candidate.slug() == wanted)
            .cloned()
            .unwrap_or(fallback);
        Self {
            catalogue,
            candidates,
        }
    }

    /// Puts the sources' playback in place of the catalogue's own. A source that is not signed
    /// in, or cannot be reached, is left out and the rest still play.
    async fn combine(&self, session: ProviderSession) -> ProviderSession {
        let mut lanes = Vec::new();
        for source in self
            .candidates
            .iter()
            .filter(|source| SOUND.contains(&source.slug()))
        {
            match source.restore().await {
                Ok(Some(found)) => lanes.push(Lane {
                    id: source.slug(),
                    api: found.api,
                    playback: found.playback,
                    qualities: found.capabilities.qualities,
                }),
                Ok(None) => log::warn!("combine: {} is not signed in", source.name()),
                Err(error) => log::warn!("combine: cannot restore {}: {error:#}", source.name()),
            }
        }
        // The quality picker offers the levels of the service that plays, not the catalogue's.
        let qualities = Config::load()
            .order()
            .first()
            .and_then(|id| lanes.iter().find(|lane| lane.id == *id))
            .map_or(session.capabilities.qualities, |lane| lane.qualities);
        ProviderSession {
            playback: Arc::new(Factory::new(session.api.clone(), lanes)),
            capabilities: Capabilities {
                qualities,
                ..session.capabilities
            },
            ..session
        }
    }
}

#[async_trait]
impl MusicProvider for CombineProvider {
    fn name(&self) -> &'static str {
        "Combine"
    }

    fn slug(&self) -> &'static str {
        "combine"
    }

    fn link(&self, link: &str) -> Option<Linked> {
        self.catalogue.link(link)
    }

    fn reach(&self) -> Option<String> {
        self.catalogue.reach()
    }

    fn sign_in_options(&self) -> Vec<SignIn> {
        self.catalogue.sign_in_options()
    }

    fn stored(&self) -> bool {
        self.catalogue.stored()
    }

    fn stored_guest(&self) -> bool {
        self.catalogue.stored_guest()
    }

    fn account_name(&self) -> Option<String> {
        self.catalogue.account_name()
    }

    fn public_art(&self) -> bool {
        self.catalogue.public_art()
    }

    fn listening_to(&self) -> &'static str {
        self.catalogue.listening_to()
    }

    fn protected(&self) -> bool {
        self.candidates.iter().any(|source| source.protected())
    }

    async fn restore(&self) -> Result<Option<ProviderSession>> {
        match self.catalogue.restore().await? {
            Some(session) => Ok(Some(self.combine(session).await)),
            None => Ok(None),
        }
    }

    async fn sign_in(
        &self,
        method: SignIn,
        prompt: PromptSink,
        input: InputSource,
    ) -> Result<ProviderSession> {
        let session = self.catalogue.sign_in(method, prompt, input).await?;
        Ok(self.combine(session).await)
    }

    fn abandon(&self) {
        self.catalogue.abandon();
    }

    fn sign_out(&self) {
        self.catalogue.sign_out();
    }

    fn web_sign_in(&self) -> Option<WebSignIn> {
        self.catalogue.web_sign_in()
    }
}
