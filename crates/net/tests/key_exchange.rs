//! The key exchange two peers agree on (ADR 0221): the hybrid `X25519MLKEM768`
//! between two of this build, and plain X25519 with an installed version,
//! which knows no other, whichever of the two dials.

#![cfg(not(target_family = "wasm"))]
#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use iroh::Endpoint;
use iroh::endpoint::presets;
use lumepeer_net::{ALPN_CONTROL, LUMEPEER, PeerEndpoint};
use rustls::crypto::{CryptoProvider, aws_lc_rs};

/// An endpoint as installed builds make it, with no ML-KEM to offer or take.
async fn installed() -> Endpoint {
    let classical = CryptoProvider {
        kx_groups: vec![aws_lc_rs::kx_group::X25519],
        ..aws_lc_rs::default_provider()
    };
    Endpoint::builder(presets::Minimal)
        .crypto_provider(Arc::new(classical))
        .alpns(vec![ALPN_CONTROL.to_vec()])
        .bind()
        .await
        .unwrap()
}

async fn this_build() -> PeerEndpoint {
    PeerEndpoint::bind_local(&LUMEPEER, iroh::SecretKey::generate())
        .await
        .unwrap()
}

#[tokio::test]
async fn two_of_this_build_agree_a_post_quantum_key() {
    let host = this_build().await;
    let guest = this_build().await;
    let addr = host.addr();
    let (accepted, dialed) = tokio::join!(host.accept(), guest.connect_control(addr));
    assert!(accepted.unwrap().unwrap().is_post_quantum());
    assert!(dialed.unwrap().is_post_quantum());
}

#[tokio::test]
async fn an_installed_guest_is_let_in() {
    let host = this_build().await;
    let guest = installed().await;
    let addr = host.addr();
    let (accepted, dialed) = tokio::join!(host.accept(), guest.connect(addr, ALPN_CONTROL));
    assert!(!accepted.unwrap().unwrap().is_post_quantum());
    dialed.unwrap();
}

#[tokio::test]
async fn an_installed_host_is_still_reached() {
    let host = installed().await;
    let guest = this_build().await;
    let addr = host.addr();
    let accept = async { host.accept().await.unwrap().await.unwrap() };
    let (_accepted, dialed) = tokio::join!(accept, guest.connect_control(addr));
    assert!(!dialed.unwrap().is_post_quantum());
}
