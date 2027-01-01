//! Where a guest keeps the key its hosts know it by (ADR 0201).
//!
//! A desktop has [`lumepeer_net::keystore`], which answers at once. A page has
//! `IndexedDB` and a phone a keystore of its own, and both answer later, so
//! this asks asynchronously and a platform store is one adapter among them.

use std::io;

use iroh::SecretKey;
use lumepeer_net::NetError;
use lumepeer_net::keystore::{IDENTITY_ENTRY, Keystore};

use crate::{MaybeSend, Pending};

/// A place that keeps one guest's key between visits.
///
/// Only the 32 bytes cross this line. A store that cannot keep them says so:
/// a key that is silently new every time is a guest every host has to be
/// asked about again.
pub trait IdentityStore: MaybeSend {
    /// The key kept here, or `None` where none was yet.
    fn load(&mut self) -> Pending<'_, io::Result<Option<[u8; 32]>>>;
    /// Keeps `key`, replacing what was there.
    fn store(&mut self, key: [u8; 32]) -> Pending<'_, io::Result<()>>;
}

/// The platform keystore, or the file or memory one behind the same trait.
impl IdentityStore for Box<dyn Keystore> {
    fn load(&mut self) -> Pending<'_, io::Result<Option<[u8; 32]>>> {
        let loaded = self
            .load_identity(IDENTITY_ENTRY)
            .map(|key| key.map(|key| key.to_bytes()))
            .map_err(io::Error::other);
        Box::pin(std::future::ready(loaded))
    }

    fn store(&mut self, key: [u8; 32]) -> Pending<'_, io::Result<()>> {
        let stored = self
            .store_identity(IDENTITY_ENTRY, &SecretKey::from_bytes(&key))
            .map_err(io::Error::other);
        Box::pin(std::future::ready(stored))
    }
}

/// The key kept in `store`, made and kept there on the first visit.
///
/// # Errors
/// [`NetError::Keystore`] if the store cannot be read or written.
pub async fn load_or_create(store: &mut dyn IdentityStore) -> Result<SecretKey, NetError> {
    let refused = |error: io::Error| NetError::Keystore(error.to_string());
    if let Some(key) = store.load().await.map_err(refused)? {
        return Ok(SecretKey::from_bytes(&key));
    }
    let fresh = SecretKey::generate();
    store.store(fresh.to_bytes()).await.map_err(refused)?;
    Ok(fresh)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[tokio::test]
    async fn a_guest_comes_back_with_the_key_it_was_given_first() {
        let mut store: Box<dyn Keystore> = Box::new(lumepeer_net::keystore::MemoryKeystore::new());
        let first = load_or_create(&mut store).await.unwrap();
        let again = load_or_create(&mut store).await.unwrap();
        assert_eq!(first.public(), again.public());
    }

    /// A phone is a guest and a host at once, and keeps a key for each in one
    /// store under two names (ADR 0212). With one key for both, a relay would
    /// drop the one connection for the other.
    #[tokio::test]
    async fn two_names_in_one_store_are_two_keys() {
        type Kept = std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, [u8; 32]>>>;
        struct Named(Kept, &'static str);
        impl IdentityStore for Named {
            fn load(&mut self) -> Pending<'_, io::Result<Option<[u8; 32]>>> {
                let key = self.0.lock().unwrap().get(self.1).copied();
                Box::pin(std::future::ready(Ok(key)))
            }
            fn store(&mut self, key: [u8; 32]) -> Pending<'_, io::Result<()>> {
                self.0.lock().unwrap().insert(self.1.to_owned(), key);
                Box::pin(std::future::ready(Ok(())))
            }
        }
        let kept = Kept::default();
        let mut keys = Vec::new();
        for name in ["", "-host", "", "-host"] {
            let mut store = Named(Kept::clone(&kept), name);
            keys.push(load_or_create(&mut store).await.unwrap().public());
        }
        assert_ne!(keys[0], keys[1]);
        assert_eq!(keys[..2], keys[2..]);
    }

    /// A store that fails is an error, never a fresh key nobody kept.
    #[tokio::test]
    async fn a_store_that_cannot_keep_the_key_is_an_error() {
        struct Full;
        impl IdentityStore for Full {
            fn load(&mut self) -> Pending<'_, io::Result<Option<[u8; 32]>>> {
                Box::pin(std::future::ready(Ok(None)))
            }
            fn store(&mut self, _key: [u8; 32]) -> Pending<'_, io::Result<()>> {
                Box::pin(std::future::ready(Err(io::ErrorKind::StorageFull.into())))
            }
        }
        assert!(matches!(
            load_or_create(&mut Full).await,
            Err(NetError::Keystore(_))
        ));
    }
}
