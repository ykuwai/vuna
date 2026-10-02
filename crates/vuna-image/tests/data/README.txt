Test pictures that are part of the repository.

flat_red_64.heic  A 64x64 flat red HEVC still in a HEIF container, copied unchanged from the
                  test data of the heif-oxide 0.1.0 crate (MIT OR Apache-2.0, Copyright the
                  heif-oxide authors). It is a synthetic picture made from a flat frame. The
                  licence text is in LICENSE-heif-oxide-MIT.
cmyk-red.jpg      A 16x16 CMYK JPEG (Adobe marker, inverted channels as Photoshop and Pillow
                  write them) of pure CMYK red, made with Pillow for this repository.

hevc/             Single HEVC pictures (Annex B, one intra frame each) for tests/heic.rs, 2 to 3 KB
                  each. They were encoded for this repository with ffmpeg and libx265 from flat
                  colour quadrant pictures (red, green, blue and yellow; q128 is 128x128, tileN
                  are the 64x64 quarters, land192 is 192x128 and thumb96 its 96x64 thumbnail,
                  depth32 a grey ramp, flat2048 one grey 2048x2048 frame for the memory
                  guard). Full range BT.601 unless the name says 709tv (limited range BT.709).
                  q128_10 is 10 bit. Command shape:
                  ffmpeg -f lavfi -i <quadrants> -vf scale=out_color_matrix=bt601:out_range=full,
                  format=yuv420p -frames:v 1 -c:v libx265 -color_range pc
                  -x265-params keyint=1 -f hevc out.h265
                  They carry no third party content. tests/support/heif_builder.rs wraps them in
                  HEIF files at test time.

Everything else the tests need is generated in memory or by `cargo xtask testdata-photos`.
