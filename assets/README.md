# `jux` Brand Assets

Minimalist Swiss geometric brand kit for **`jux`** — the unified Java toolchain.

## Brand Palette

| Token | Hex | Usage |
| :--- | :--- | :--- |
| **Obsidian** | `#09090B` | Dark canvas background, light-mode wordmark |
| **Paper White** | `#FAFAFA` | Light canvas background, dark-mode wordmark |
| **Signal Vermilion** | `#FF4D1A` | Signature accent dot above `j` |
| **Hairline Dark** | `#232328` | Dark icon border |
| **Hairline Light** | `#E4E4E7` | Light icon border |

## Asset Inventory

### Vector Sources (SVG)
- `icon-dark.svg` — Primary dark app icon (`512×512`, circle-avatar safe)
- `icon-light.svg` — Light-mode app icon (`512×512`)
- `favicon.svg` — Browser tab favicon (`64×64`, boosted fill ratio for `16px`/`32px`)
- `wordmark-dark.svg` — Transparent wordmark for dark backgrounds (`420×272`)
- `wordmark-light.svg` — Transparent wordmark for light backgrounds (`420×272`)
- `wordmark-mono.svg` — Single-color wordmark using `currentColor` (`420×272`)
- `social-preview.svg` — GitHub Open Graph / Social Preview banner (`1280×640`)

### Raster Exports (`png/`)
- `png/icon-16.png` — Legacy favicon (`16×16`)
- `png/icon-32.png` — Standard favicon (`32×32`)
- `png/icon-128.png` — VS Code extension icon (`128×128`)
- `png/icon-180.png` — Apple Touch Icon (`180×180`)
- `png/icon-512.png` — High-res dark icon / GitHub avatar / PWA (`512×512`)
- `png/icon-light-512.png` — High-res light icon (`512×512`)
- `png/social-preview.png` — GitHub repository Social Preview (`1280×640`)

## Copy-Paste Snippets

### GitHub `README.md` (Auto Light/Dark Theme Switching)

```html
<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./assets/wordmark-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="./assets/wordmark-light.svg" />
    <img src="./assets/wordmark-light.svg" alt="jux" width="220" />
  </picture>
</p>
```

### Website `<head>` Favicons & OG Card

```html
<link rel="icon" type="image/svg+xml" href="/assets/favicon.svg" />
<link rel="icon" type="image/png" sizes="32x32" href="/assets/png/icon-32.png" />
<link rel="apple-touch-icon" sizes="180x180" href="/assets/png/icon-180.png" />
<meta property="og:image" content="/assets/png/social-preview.png" />
```
