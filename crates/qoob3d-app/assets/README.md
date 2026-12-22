# App icon

`icon.png` is the master (1024 px, WA-OP-06; look in `docs/design/theme.md`): the running app
sets it for its window and the Dock. `qoob3d.icns` holds the same picture in the sizes of
the Finder and goes into the bundle `qoob3d bundle` writes. Both are embedded in the binary
(`src/bundle.rs`); change them together.

## How they were made

1. The artwork, drawn by our own renderer. In a new project (`qoob3d init art`), as
   `parts/cube.rhai`:

   ```rhai
   part("cube", #{ color: "#3DE0B0" }, |deps| {
       let b = box(40, 40, 40);
       let body = fillet(b, all_edges(b), 3);
       let notch = box(20, 20, 20).move(10, -10, 20);
       cut(body, [notch])
   });
   ```

   `qoob3d render-project art --out cube.png --view iso --plain --size 1024x1024`

2. The plate under it, with Pillow (`python3 compose.py cube.png icon.png`):

   ```python
   import sys
   from PIL import Image, ImageDraw, ImageFilter

   cube = Image.open(sys.argv[1]).convert("RGBA")
   N, S, R = 1024, 824, 186  # Apple's grid: a plate of 824 px in a picture of 1024 px
   k = 4  # supersampling for a smooth plate edge
   o = (N - S) // 2
   box = [o * k, o * k, (o + S) * k, (o + S) * k]
   top, bottom = (0x2A, 0x2E, 0x34), (0x17, 0x19, 0x1C)
   grad = Image.new("RGBA", (1, N * k))
   for y in range(N * k):
       t = min(max((y / k - o) / S, 0.0), 1.0)
       grad.putpixel((0, y), tuple(round(a + (b - a) * t) for a, b in zip(top, bottom)) + (255,))
   grad = grad.resize((N * k, N * k))
   mask = Image.new("L", (N * k, N * k), 0)
   ImageDraw.Draw(mask).rounded_rectangle(box, R * k, fill=255)
   big = Image.new("RGBA", (N * k, N * k), (0, 0, 0, 0))
   big.paste(grad, (0, 0), mask)
   ImageDraw.Draw(big).rounded_rectangle(box, R * k, outline=(0x3A, 0x40, 0x48, 255), width=2 * k)
   plate = big.resize((N, N), Image.LANCZOS)
   soft = Image.new("L", (N, N), 0)
   ImageDraw.Draw(soft).rounded_rectangle([o, o + 12, o + S, o + S + 12], R, fill=110)
   shadow = Image.new("RGBA", (N, N), (0, 0, 0, 0))
   shadow.putalpha(soft.filter(ImageFilter.GaussianBlur(14)))
   out = Image.alpha_composite(shadow, plate)
   size = 600
   out.alpha_composite(cube.resize((size, size), Image.LANCZOS), ((N - size) // 2, (N - size) // 2 + 4))
   out.save(sys.argv[2])
   ```

3. The icon file, with Apple's tools:

   ```sh
   mkdir qoob3d.iconset
   for s in 16 32 128 256 512; do
     sips -z $s $s icon.png --out qoob3d.iconset/icon_${s}x${s}.png
     sips -z $((s * 2)) $((s * 2)) icon.png --out qoob3d.iconset/icon_${s}x${s}@2x.png
   done
   iconutil -c icns qoob3d.iconset -o qoob3d.icns
   ```
