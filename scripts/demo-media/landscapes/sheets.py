"""Contact sheets: the photos at a glance, the photos larger, and frames pulled out of
the encoded videos (so they show what a player will actually decode)."""

import glob
import os
import subprocess

from PIL import Image, ImageDraw, ImageFont

BG = (18, 18, 20)
FG = (225, 225, 225)


def _font(size):
    try:
        return ImageFont.load_default(size=size)
    except TypeError:
        return ImageFont.load_default()


def _tile(im, w, h):
    """Fits a picture inside w x h without cropping."""
    im = im.copy()
    im.thumbnail((w, h), Image.LANCZOS)
    t = Image.new("RGB", (w, h), BG)
    t.paste(im, ((w - im.width) // 2, (h - im.height) // 2))
    return t


def photo_sheet(paths, out, cols=4, tile_w=480, label=True):
    tile_h = int(tile_w * 0.75)
    pad = 12
    lab = 24 if label else 0
    rows = (len(paths) + cols - 1) // cols
    sheet = Image.new("RGB", (cols * (tile_w + pad) + pad, rows * (tile_h + pad + lab) + pad), BG)
    d = ImageDraw.Draw(sheet)
    f = _font(15 if tile_w < 700 else 20)
    for i, p in enumerate(paths):
        r, c = divmod(i, cols)
        x = pad + c * (tile_w + pad)
        y = pad + r * (tile_h + pad + lab)
        with Image.open(p) as im:
            sheet.paste(_tile(im.convert("RGB"), tile_w, tile_h), (x, y))
            if label:
                d.text((x, y + tile_h + 4), f"{os.path.basename(p)}  {im.width}x{im.height}", fill=FG, font=f)
    sheet.save(out, quality=90)
    return out


def _frame(path, t, w):
    r = subprocess.run(
        ["ffmpeg", "-v", "error", "-ss", f"{t:.3f}", "-i", path, "-frames:v", "1",
         "-vf", f"scale={w}:-2", "-f", "image2pipe", "-vcodec", "png", "-"],
        capture_output=True, check=True,
    )
    import io

    return Image.open(io.BytesIO(r.stdout)).convert("RGB")


def _duration(path):
    r = subprocess.run(
        ["ffprobe", "-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0", path],
        capture_output=True, text=True, check=True,
    )
    return float(r.stdout.strip())


def video_sheet(paths, out, per_row=6, tile_w=320):
    tile_h = tile_w * 9 // 16
    pad = 8
    lab = 22
    sheet = Image.new("RGB", (per_row * (tile_w + pad) + pad, len(paths) * (tile_h + pad + lab) + pad), BG)
    d = ImageDraw.Draw(sheet)
    f = _font(15)
    for r, p in enumerate(paths):
        dur = _duration(p)
        y = pad + r * (tile_h + pad + lab)
        d.text((pad, y), f"{os.path.basename(p)}  {dur:.1f} s", fill=FG, font=f)
        for c in range(per_row):
            t = dur * (c + 0.5) / per_row
            try:
                im = _frame(p, t, tile_w)
            except subprocess.CalledProcessError:
                continue
            sheet.paste(_tile(im, tile_w, tile_h), (pad + c * (tile_w + pad), y + lab))
    sheet.save(out, quality=90)
    return out


def make_all(out_dir):
    made = []
    photos = sorted(glob.glob(os.path.join(out_dir, "photos", "*.jpg")))
    if photos:
        made.append(photo_sheet(photos, os.path.join(out_dir, "sheet-photos.jpg")))
        made.append(photo_sheet(photos, os.path.join(out_dir, "sheet-photos-large.jpg"), cols=2, tile_w=960))
    videos = sorted(glob.glob(os.path.join(out_dir, "videos", "*.mp4")))
    if videos:
        made.append(video_sheet(videos, os.path.join(out_dir, "sheet-videos.jpg")))
    return made
