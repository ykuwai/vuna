# Linux video stall with hidden controls

## Symptom

On the play page (the rounded player, not fullscreen), the picture froze as soon as the
controls hid, while the sound went on. Moving the mouse brought it back.

## Cause

The femtovg renderer draws an item with a rounded `clip` (or `opacity < 1`) through a cached
layer (`i_slint_core::item_rendering::render_layer`). That cache is invalidated only when one
of the properties it read changes. mpv draws every picture into the same OpenGL texture, shown
as a `BorrowedOpenGLTexture` image whose id never changes, so a new picture changes nothing
Slint can see: the window was redrawn, but the cached layer with the old picture was reused.
While the controls were shown, the seek bar and the time changed every few frames and
invalidated the layer along the way; once they hid, nothing did. Fullscreen has no rounded
corners and so no layer, which is why it never froze there.

## Fix

`VideoView.frame-tick` goes up on each mpv update callback (`notify::VideoRedraw`), and the
video `Image` reads it (`source-clip-x: VideoView.frame-tick * 0`), so each new picture
invalidates every layer above it.

An earlier attempt (8512aaa) retried the redraw request every 100 ms until the render hook ran,
on the theory that a redraw request was lost. Redraws were not lost; it was removed once the
real cause was fixed.
