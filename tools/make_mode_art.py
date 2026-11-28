"""Cuts the mode chooser's pictures from the AA REPLAY art kit's generated pictures (the owner's own generated art).

    python -I tools/make_mode_art.py D:/research/aaemu35/Art/aa-replay-kit/generated

- assets/art/mode_pts.jpg     from loading_arena.png (the arena loading screen: a duel in the sunlit colosseum),
                              upright, around the two fighters: the chooser's PTS half
- assets/art/mode_pts_wide.jpg the same picture whole, smaller: the PTS page's backdrop
- assets/art/mode_replay.jpg  from loading_main_world.png (the open-world loading screen: the bridge, the waterfalls
                              and the dragon), upright: the chooser's Replay half

The kit (Art/aa-replay-kit in the server repo, README there) is made for AA REPLAY by an image AI from the owner's
prompts; nothing in it is AA Classic's art. The window shows the upright ones in greyscale and brings one to colour
under the mouse (gui/screens/chooser.rs).
"""
import os
import sys

from PIL import Image, ImageOps

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "..", "assets", "art")
UPRIGHT = (1080, 1260)

# output: (kit picture, horizontal centre of the cut 0..1)
CUTS = {
    "mode_pts": ("loading_arena.png", 0.66),
    "mode_replay": ("loading_main_world.png", 0.74),
}


def main(kit):
    os.makedirs(OUT, exist_ok=True)
    for name, (src, cx) in CUTS.items():
        img = Image.open(os.path.join(kit, src)).convert("RGB")
        cut = ImageOps.fit(img, UPRIGHT, Image.LANCZOS, centering=(cx, 0.5))
        save(cut, name)
    wide = Image.open(os.path.join(kit, "loading_arena.png")).convert("RGB")
    wide.thumbnail((1600, 1000), Image.LANCZOS)
    save(wide, "mode_pts_wide")


def save(img, name):
    path = os.path.join(OUT, name + ".jpg")
    img.save(path, quality=88, optimize=True, progressive=True)
    print(name, img.size, os.path.getsize(path))


if __name__ == "__main__":
    main(sys.argv[1])
