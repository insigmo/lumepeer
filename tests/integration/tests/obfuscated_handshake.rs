//! The control handshake and consent over the obfuscated transport (§17.1;
//! gap-tasks/21 task 2).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::net::{Ipv4Addr, SocketAddr};

use ed25519_dalek::SigningKey;
use iroh_base::PublicKey as NodeId;
use lumepeer_core::consent::Role;
use lumepeer_core::protocol::{Direction, MessageKind};
use lumepeer_core::session::{SessionManager, SessionState};
use lumepeer_net::LUMEPEER;
use lumepeer_net::connection::{Channel, guest_handshake, host_handshake};
use lumepeer_net::obfuscated_endpoint::{GuestObfuscatedEndpoint, bind_host_via};

const INVITE: [u8; 16] = [0x3c; 16];

/// A throwaway endpoint identity. Fixed bytes rather than random so a
/// failure is the same failure twice.
fn identity(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn node_id(identity: &SigningKey) -> NodeId {
    NodeId::from_bytes(&identity.verifying_key().to_bytes()).unwrap()
}

/// gap-tasks/21 task 2, and the other half of its definition of done: the
/// control handshake and a full consent exchange run over the obfuscated
/// transport between two local endpoints.
///
/// The point is the *wire*, not the socket. `obfuscate.rs` already has its
/// own codec tests and `stun.rs` its own vectors; what had never been shown
/// is that everything above the transport — `Channel::from_alpn` off a
/// negotiated ALPN, `host_handshake`/`guest_handshake`, and the consent
/// exchange `SessionManager` resolves — works unchanged when the bytes go
/// through this endpoint instead of iroh's. Nothing in this test knows
/// which transport it is on, which is the property being asserted
/// (ADR 0080).
#[tokio::test(flavor = "multi_thread")]
async fn the_handshake_and_consent_run_over_the_obfuscated_transport() {
    let host_identity = identity(1);
    let guest_identity = identity(2);
    let guest_id = node_id(&guest_identity);

    // No reflector: this pair is on one machine, so the address a public
    // STUN server would report is neither available nor wanted. The
    // endpoint binds and accepts all the same — `public_addr: None` is an
    // ordinary outcome, not a failure (task 1 item 3).
    let host = bind_host_via(&LUMEPEER, &INVITE, &host_identity, &[], None)
        .await
        .unwrap();
    assert!(host.public_addr.is_none());
    let target = SocketAddr::new(
        Ipv4Addr::LOCALHOST.into(),
        host.local_addr().unwrap().port(),
    );
    let fingerprint = host.cert_fingerprint;

    let host_side = tokio::spawn(async move {
        let connection = host.accept().await.unwrap().unwrap();
        // The ALPN came out of a `noq` handshake and is read by the same
        // function that reads iroh's (§4.1).
        assert_eq!(
            Channel::from_alpn(connection.alpn()),
            Some(Channel::Control)
        );
        assert!(connection.is_obfuscated());
        let (mut control, hello) = host_handshake(connection).await.unwrap();
        let peer = control.peer();

        let mut sessions = SessionManager::new();
        let request = control.recv().await.unwrap();
        assert_eq!(request.kind, MessageKind::ConsentRequest);
        assert_eq!(request.direction, Direction::GuestToHost);
        sessions
            .request_consent_as(peer, hello.role_request)
            .unwrap();
        sessions.grant(peer, Role::ViewOnly).unwrap();
        assert_eq!(sessions.state(&peer), SessionState::Active);
        control
            .send(MessageKind::ConsentGrant(Role::ViewOnly))
            .await
            .unwrap();
        // Held until the guest has read the grant: dropping the control
        // connection closes the QUIC connection under it.
        (peer, control)
    });

    let guest = GuestObfuscatedEndpoint::bind(
        &LUMEPEER,
        &INVITE,
        &guest_identity,
        node_id(&host_identity),
        target,
        fingerprint,
        None,
    )
    .unwrap();
    let connection = guest.connect(LUMEPEER.control_alpn).await.unwrap();
    let mut control = guest_handshake(connection, Role::FullControl, Vec::new(), Vec::new())
        .await
        .unwrap();
    // The host assigned a session id in its `HelloAck` (§9.1).
    let session_id = control.session_id();
    assert_ne!(session_id, [0u8; 16]);

    control.send(MessageKind::ConsentRequest).await.unwrap();
    let grant = control.recv().await.unwrap();
    // Asked for FullControl, granted ViewOnly: the host decides, here as
    // everywhere (§2.3).
    assert_eq!(grant.kind, MessageKind::ConsentGrant(Role::ViewOnly));
    assert_eq!(grant.direction, Direction::HostToGuest);
    assert_eq!(grant.session_id, session_id);

    let (peer, _host_control) = host_side.await.unwrap();
    assert_eq!(
        peer, guest_id,
        "the host must see the guest's own endpoint identity, exactly as on the iroh path"
    );

    guest.close().await;
}
