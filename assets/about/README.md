# Starbound

The About scene runs for 68 seconds in the AES content area. The renderer
in `src/about` draws the buildings, sky, reflections, bloom, type and
pixel-to-star transition on the GPU. All files used at runtime are embedded
by the Rust compiler. The original preview movie is not a runtime asset.

- `panels.bin` contains 48-byte little-endian records sorted by origin Z.
  Each record has four float3 values for origin, side, up and material.
  Keep the ordering when updating geometry, since both city passes use it
  to select visible streets.
- `flight.bin` holds 60 camera keys per second, interpolated at display
  time. Each key contains three float4 camera columns with eye XYZ in
  their W components, then seconds, flight time, bass envelope and focal
  length. The envelope comes from the approved soundtrack.
- `starbound.pcm` contains the approved Velocity soft intro and full score as
  48 kHz stereo signed 16-bit little-endian audio.
  The output callback supplies the animation clock. Without audio the
  show uses the monotonic clock.
- `aruan.png` is the round portrait above the creator credit, transparent
  outside its glowing ring.
  `group.png` has nine 170-pixel rows for the heading, ByteDrag0n,
  WhyIsSandwich, Outerbeast, Jakob, Geominorai, KrossX, Layla Lee and
  the closing line. Keep the shader row count in sync with this atlas.
- Other PNGs are static signs and lettering. The RGB channels of
  `stitle.png` isolate the three initials. Its alpha carries the
  remaining letters. Preserve channels even where alpha is zero.
- `clip0.h264` through `clip6.h264` are silent four-second cuts from
  the supplied gameplay recordings. Use 864 × 616 at 60 fps, Annex B
  H.264 baseline with one slice per frame and no B-frames. The composite
  shader restores each display's aspect ratio.

Run `cargo test --release about::` for menu, audio, quality and clip checks.
Run `cargo test --release live_flight -- --ignored` with a graphics adapter
to exercise the render graph. Set `AES_ABOUT_FRAMES` to an existing
directory to save reference frames from that test.
