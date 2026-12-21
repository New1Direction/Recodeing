# Live wallpapers

The dashboard can run a live wallpaper behind the workspace: your own video or image, or a
self-contained HTML/WebGL page. Open the appearance menu (the palette button in the top bar),
open **Wallpaper** under **Customize**, and pick one.

There are no built-in scenes. The 24 generative scenes that used to ship, and the appearance
presets that used them, were removed to make the page smaller; their sources are in the
`v1.26.0` tag. A choice saved for one of them reads as no wallpaper.

## What you can use

| Kind | Files | Notes |
| --- | --- | --- |
| Video | `.mp4`, `.m4v`, `.webm`, `.mov`, `.mkv`, `.ogv` | Muted and looped. Whether a file plays depends on the codecs your browser supports. |
| Image | `.gif`, `.png`, `.jpg`, `.webp`, `.avif` | Animated GIF, WebP and AVIF animate. |
| Page | `.html`, `.htm` | One self-contained file, 8 MB or less. See the rules below. |

Add a file with **Add your own** or drop it on the picker. Files are copied into the
`wallpapers` folder of your Recodeing config directory, up to 64 files of 256 MB each. They are
never read from a project, so a cloned repository cannot supply a wallpaper.

**Dim** and **Blur** keep text readable over a busy wallpaper. The choice and both settings are
remembered across launches.

## The wallpaper as status

With **React to what the agent is doing** on, the wallpaper is ambient status:

| Dashboard state | What the wallpaper does |
| --- | --- |
| Resting | A video plays at normal speed. |
| Working | A video plays up to 30% faster; a page is told how busy the agent is. |
| A turn finishes | One soft glow from the bottom edge. |
| A turn fails or needs attention | One red glow. |

## Writing an HTML wallpaper

An HTML wallpaper is a single file that draws to the whole window. It runs in a sandboxed frame:

- scripts and inline styles work; WebGL, canvas, WebAssembly and workers from `blob:` work;
- **every network request is refused**, so fonts, images and scripts must be inline or `data:`;
- it has an opaque origin: no access to the dashboard page, cookies or storage, no forms,
  popups or navigation.

To react to the agent, listen for one message:

```html
<script>
  addEventListener("message", (event) => {
    const data = event.data;
    if (!data || data.type !== "recode:state") return;
    // data.activity: 0 (resting) to 1 (working flat out)
    // data.status:   "rest" | "busy" | "alert"   (sent when the status changes)
    // data.event:    "ready" | "done" | "alert"  (sent once, when it happens)
    // data.colors:   { bg, a, b } as [r, g, b] in 0..1, from the active theme
  });
</script>
```

The message is sent on load, on every status change, and when the theme changes. Treat missing
fields as "no change".

## Limits

- A wallpaper uses GPU, CPU and battery while the window is visible. A video is paused when the
  window is hidden; the dashboard cannot bound the cost of a video or page you add, and it does
  not stop a video or a page when the system asks for reduced motion.
- A page wallpaper only reacts if it handles the message above. Videos and images react only
  through playback speed and the glow.
- Uploads are held in memory while they are saved.
- The browser-only build has no wallpapers: adding files needs the local app.
- The sandbox is enforced by the browser. Run pages from people you would run a web page from.
