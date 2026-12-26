# Ferrosky icon kit

The icon pairs a forged, oxide-copper aperture with a pale blue guide star. The ring’s oblique opening and cut faces evoke machined telescope hardware, while the star evokes the point a mount tracks during a long exposure. The broad band, clipped star tips and open gap give the mark a readable silhouette at tray size. Night mode renders both shapes in dark red against black for use at the telescope.

## Included assets

| Asset | Use |
| --- | --- |
| `svg/ferrosky-master.svg` | 1024 × 1024 full-color night-blue tile with an approximately 80% centered mark |
| `svg/ferrosky-monochrome.svg` | Black glyph on transparency for tray, menu bar and favicon. It can be tinted by the host. |
| `svg/ferrosky-night-mode.svg` | Red-only mark on black |
| `svg/ferrosky-macos.svg` and `macos/ferrosky.icns` | Inset rounded-square tile with transparent corners |
| `svg/ferrosky-windows-linux.svg` and `windows/ferrosky.ico` | Color mark on a transparent square canvas. The SVG and PNGs also suit Raspberry Pi desktop use. |
| `favicon/favicon.ico` | Multi-size monochrome favicon |
| `png/` | All five variants and desktop treatments at 16, 24, 32, 48, 64, 128, 256, 512 and 1024 px |
| `android/` | Separate 108 dp foreground and background layers in SVG and Android XML |

## Android

The mark sits inside the 72 dp viewport and fits inside a centered 66 dp
circle. The background fills the 108 dp canvas. Copy the resources under
`android/res/` into the app's resource tree and reference `@mipmap/ferrosky`
for the API 26+ adaptive icon. For a launcher icon on earlier Android
versions, supply the legacy PNG as the default mipmap resource.
See the [Android adaptive icon guide](https://developer.android.com/develop/ui/compose/system/icon_design_adaptive)
and the [AdaptiveIconDrawable reference](https://developer.android.com/reference/android/graphics/drawable/AdaptiveIconDrawable).

## macOS

The ICNS includes 16, 32, 128, 256 and 512 pt representations at 1× and 2×.
The full-color square master can also be used for a build pipeline that
[masks the icon at the system level](https://developer.apple.com/design/human-interface-guidelines/app-icons?country=63).
