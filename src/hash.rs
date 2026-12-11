//! Hashing that can stop and go on: the hash of a blob that arrives over
//! several requests.

use anyhow::{Context, Result};
use sha2::digest::common::hazmat::{SerializableState, SerializedState};
use sha2::{Digest as _, Sha256, Sha512};

use crate::name::{Algorithm, Digest};

/// The hash of the bytes it has been given so far. Its state can be saved
/// and restored, so the bytes don't have to come in one go, or to the same
/// process.
#[derive(Clone, Debug)]
pub struct Hasher(Inner);

#[derive(Clone, Debug)]
enum Inner {
    Sha256(Sha256),
    Sha512(Sha512),
}

impl Hasher {
    /// A hasher of `algorithm` that has been given no bytes.
    pub fn new(algorithm: Algorithm) -> Self {
        Self(match algorithm {
            Algorithm::Sha256 => Inner::Sha256(Sha256::new()),
            Algorithm::Sha512 => Inner::Sha512(Sha512::new()),
        })
    }

    /// The hasher that [`Hasher::state`] described.
    pub fn restore(algorithm: Algorithm, state: &[u8]) -> Result<Self> {
        let restored = match algorithm {
            Algorithm::Sha256 => restore(state).map(Inner::Sha256),
            Algorithm::Sha512 => restore(state).map(Inner::Sha512),
        };
        restored.map(Self).with_context(|| {
            format!(
                "{} bytes are not the state of a {} hasher",
                state.len(),
                algorithm.as_str()
            )
        })
    }

    /// The algorithm of the hash.
    pub fn algorithm(&self) -> Algorithm {
        match self.0 {
            Inner::Sha256(_) => Algorithm::Sha256,
            Inner::Sha512(_) => Algorithm::Sha512,
        }
    }

    /// Hashes `data` after the bytes given before.
    pub fn update(&mut self, data: &[u8]) {
        match &mut self.0 {
            Inner::Sha256(hasher) => hasher.update(data),
            Inner::Sha512(hasher) => hasher.update(data),
        }
    }

    /// What [`Hasher::restore`] needs to go on from here: some two hundred
    /// bytes at most.
    pub fn state(&self) -> Vec<u8> {
        match &self.0 {
            Inner::Sha256(hasher) => hasher.serialize().to_vec(),
            Inner::Sha512(hasher) => hasher.serialize().to_vec(),
        }
    }

    /// The digest of the bytes given.
    pub fn finish(self) -> Digest {
        let algorithm = self.algorithm();
        let digest = match self.0 {
            Inner::Sha256(hasher) => Digest::from_hash(algorithm, &hasher.finalize()),
            Inner::Sha512(hasher) => Digest::from_hash(algorithm, &hasher.finalize()),
        };
        digest.expect("a hash has the length of its algorithm's hashes")
    }
}

fn restore<H: SerializableState>(state: &[u8]) -> Option<H> {
    let state = <&SerializedState<H>>::try_from(state).ok()?;
    H::deserialize(state).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALGORITHMS: [Algorithm; 2] = [Algorithm::Sha256, Algorithm::Sha512];

    fn digest_of(algorithm: Algorithm, data: &[u8]) -> Digest {
        let mut hasher = Hasher::new(algorithm);
        hasher.update(data);
        hasher.finish()
    }

    #[test]
    fn hashes_to_the_digests_everyone_knows() {
        assert_eq!(
            digest_of(Algorithm::Sha256, b"").as_str(),
            "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            digest_of(Algorithm::Sha256, b"abc").as_str(),
            "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            digest_of(Algorithm::Sha512, b"abc").as_str(),
            "sha512:ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a\
             2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f"
        );
    }

    #[test]
    fn goes_on_from_a_saved_state() {
        let data: Vec<u8> = (0..1000u32).map(|n| (n % 251) as u8).collect();
        for algorithm in ALGORITHMS {
            let whole = digest_of(algorithm, &data);
            for split in [0, 1, 63, 64, 65, 127, 128, 129, 500, 1000] {
                let mut first = Hasher::new(algorithm);
                first.update(&data[..split]);
                let state = first.state();
                assert!(state.len() <= 256, "{} bytes", state.len());

                let mut second = Hasher::restore(algorithm, &state).unwrap();
                assert_eq!(second.algorithm(), algorithm);
                second.update(&data[split..]);
                assert_eq!(second.finish(), whole, "{algorithm:?} split at {split}");
            }
        }
    }

    #[test]
    fn refuses_a_state_that_is_not_one() {
        let sha256 = Hasher::new(Algorithm::Sha256).state();
        let sha512 = Hasher::new(Algorithm::Sha512).state();
        assert_ne!(sha256.len(), sha512.len());

        for (algorithm, state) in [
            (Algorithm::Sha256, &sha512[..]),
            (Algorithm::Sha512, &sha256[..]),
            (Algorithm::Sha256, &sha256[1..]),
            (Algorithm::Sha256, &[]),
        ] {
            let error = Hasher::restore(algorithm, state).unwrap_err();
            assert_eq!(
                error.to_string(),
                format!(
                    "{} bytes are not the state of a {} hasher",
                    state.len(),
                    algorithm.as_str()
                )
            );
        }

        let mut broken = sha256.clone();
        *broken.last_mut().unwrap() = 0xff;
        assert!(Hasher::restore(Algorithm::Sha256, &broken).is_err());
    }
}
