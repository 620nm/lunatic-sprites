# Moonfell parity fixtures

`sprite.png` is a synthetic palette sprite. `sprite.N.png` is the normal map that
Pixel Art Lighter v3.6.1's own `generateTexture` (run in Node) produces for it, with
settings N listed in `src/moonfell.rs` (`parity::configs`). The Rust port must
reproduce them byte for byte.
