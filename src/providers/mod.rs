//! Provider registry and native request protocols.
//!
//! Subscription sign-in is implemented only where the vendor documents a
//! third-party flow. Other providers use an API key at their documented endpoint.
pub mod auth;
pub mod registry;
pub mod schema;
pub mod updates;
