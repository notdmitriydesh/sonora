//! Combine: one service's catalogue and library, played from whichever other service has the
//! track. The first source that finds a match plays it, and the next one takes over when it
//! cannot. Every source plays on its own account and plan, so nothing here changes what a
//! service lets its listener hear.

mod matching;
mod player;

use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;
use music::{
    InputSource, MusicProvider, PromptSink, ProviderSession, SignIn, WebSignIn, link::Linked,
};

use crate::player::{Factory, Lane};

/// A provider whose library comes from `catalogue` and whose sound comes from `sources`, in
/// the order they are tried.
pub struct CombineProvider {
    catalogue: Arc<dyn MusicProvider>,
    sources: Vec<Arc<dyn MusicProvider>>,
}

impl CombineProvider {
    pub fn new(catalogue: Arc<dyn MusicProvider>, sources: Vec<Arc<dyn MusicProvider>>) -> Self {
        Self { catalogue, sources }
    }

    /// Puts the sources' playback in place of the catalogue's own. A source that is not signed
    /// in, or cannot be reached, is left out and the rest still play.
    async fn combine(&self, session: ProviderSession) -> ProviderSession {
        let mut lanes = Vec::new();
        for source in &self.sources {
            match source.restore().await {
                Ok(Some(found)) => lanes.push(Lane {
                    api: found.api,
                    playback: found.playback,
                    qualities: found.capabilities.qualities,
                }),
                Ok(None) => log::warn!("combine: {} is not signed in", source.name()),
                Err(error) => log::warn!("combine: cannot restore {}: {error:#}", source.name()),
            }
        }
        ProviderSession {
            playback: Arc::new(Factory::new(session.api.clone(), lanes)),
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
        self.sources.iter().any(|source| source.protected())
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
