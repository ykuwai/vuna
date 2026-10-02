Test pictures that are part of the repository.

flat_red_64.heic  A 64x64 flat red HEVC still in a HEIF container, copied unchanged from the
                  test data of the heif-oxide 0.1.0 crate (MIT OR Apache-2.0, Copyright the
                  heif-oxide authors). It is a synthetic picture made from a flat frame. The
                  licence text is in LICENSE-heif-oxide-MIT.
cmyk-red.jpg      A 16x16 CMYK JPEG (Adobe marker, inverted channels as Photoshop and Pillow
                  write them) of pure CMYK red, made with Pillow for this repository.

Everything else the tests need is generated in memory or by `cargo xtask testdata-photos`.
