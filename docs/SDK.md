# Native vendor SDKs

With driver isolation enabled, desktop and standalone daemons outside simulation look for all
supported native camera libraries in the SDK roots below. Explicit settings take priority
for each driver. On Windows x64 it also checks vendor folders under the standard N.I.N.A. installation's
`External/x64` directory. The libraries stay in place. A veTEC 533 can appear as both
veTEC533C (Omegon) and ATR533C (ToupTek). Choose one driver for that physical camera.
Restart the daemon after installing an SDK. Services require explicit configuration.

On supported ToupTek-family cameras, select **Rig → Camera** to change the live conversion
gain and Ultra mode. **Capture** can override readout for an exposure. Leave it on camera
default to inherit the active settings. Numeric gain, black level and USB speed are separate
controls. Availability depends on model flags and the functions the loaded SDK provides.

The cooling controls show sensor temperature in degrees Celsius. **Cool to target** and
**Warm camera** use the daemon's temperature ramp. The power indicator is the ratio of
current to maximum TEC voltage reported by the SDK, sampled at most every three seconds.
The dew heater can operate independently of cooling. Switching it on retains an existing
positive setting or starts at level one. The public camera switch does not expose a level
selector or an independent fan speed.

Ferrosky finds the vendor libraries that are installed in the search directories below, also as a service. Set a key
in `[sdk]` only for a library elsewhere or to prefer another one. With `isolate = false` or
simulated devices only the configured libraries are used. Install the vendor's
library for the daemon's operating system and architecture. Vendor SDK libraries are
installed separately from Ferrosky. [ZWO SDKs](https://www.zwoastro.com/software/product-sdk/), [QHYCCD drivers](https://www.qhyccd.com/download/), [Player One SDKs](https://www.player-one-astronomy.com/service/software/)

| Configuration key | Equipment |
|---|---|
| `sdk.asi` | ZWO ASI cameras |
| `sdk.zwo` | Directory containing the ZWO EAF and EFW libraries |
| `sdk.qhy` | QHY cameras and compatible attached filter wheels |
| `sdk.player_one` | Player One cameras |
| `sdk.player_one_wheel` | Player One filter wheels |
| `sdk.svbony` | SVBony cameras using the software-trigger interface |
| `sdk.oasis` | Directory containing the Astroasis Oasis focuser and filter wheel libraries (`OasisFocuser.dll`, `OasisFilterWheel.dll`; on Linux `liboasisfocuser.so`, `liboasisfilterwheel.so`) |
| `sdk.atik` | Atik cameras, their internal filter wheels and EFW filter wheels: the file `AtikCameras.dll` (with `Atik.Core.dll` and `libiomp5md.dll` beside it), on Linux `libatikcameras.so` |
| `sdk.canon` | Canon EOS cameras on Windows: the 64-bit file `EDSDK.dll`, with the other files of Canon's package beside it. Canon gives the EDSDK to registered developers. RAW pictures also need `files.raw_library` (LibRaw). Linux and macOS use libgphoto2 instead and need no setting. |
| `sdk.fli` | Finger Lakes Instrumentation cameras and filter wheels: the file `libfli64.dll` (64-bit build), on Linux `libfli.so` |
| `sdk.moravian` | Moravian Instruments cameras and filter wheels, Windows only: the directory with `cxusb.dll` (Cx cameras) and `gxusb.dll` (Gx cameras). Ethernet adapters are not supported. |
| `sdk.sbig` | SBIG cameras with their filter wheels over USB, Windows only: the file `SBIGUDrv.dll`. The guide sensor and adaptive optics are not supported. |
| `sdk.mgen3` | Lacerta MGEN-3 autoguider: the file `MG3lib.dll`. The MGEN-2 needs no library. |
| `sdk.touptek` | ToupTek-compatible camera SDKs. Each entry has a `library` and `family`. |

Use an absolute path or a name relative to a trusted SDK directory. Relative paths
are searched in `FERROSKY_SDK_PATH`, the `sdk/<os>-<arch>` directory beside
`ferroskyd`, then the platform library directories: on Linux `lib`, `lib64` and the architecture's own directory below
`/usr/local` and `/usr`, and the directories in `/etc/ld.so.conf`. A name with a version such as `libASICamera2.so.1` counts
too. Restart Ferrosky after installing a library. ToupTek family names are
`touptek`, `altair`, `mallincam`, `ogma`, `omegon`, `risingcam`, and `svbony`.
Use only one entry for a given family.

## Each library runs in its own process

A vendor library can crash or stop answering. `ferroskyd` therefore starts itself once more for each library
that is installed and needed (`ferroskyd --sdk-host asi` in the list of processes). When such a process ends, only the
devices of this vendor are lost; guiding, the mount and the other devices go on. A running sequence connects the lost
devices again, which starts a new process. After repeated crashes the next start waits up to 40 seconds.

The process stops one minute after the last device was disconnected. Its messages are in Ferrosky's log with the
field `vendor`. What the library prints itself appears at the level `debug`.

With this setting the daemon loads the libraries itself, as older versions did:

```toml
[drivers]
isolate = false
```

The MGEN-3 library (`sdk.mgen3`) always runs in the daemon.

To obtain a release archive, supply the vendor's published HTTPS URL and a SHA-256
digest from a trusted release record. The CLI writes the archive only after its bytes
match the digest.

```sh
ferrosky sdk fetch --url "$SDK_ARCHIVE_URL" --sha256 "$SDK_SHA256" --output vendor-sdk.zip
```

Follow the vendor's installation instructions and configure the resulting library path.
On Linux, the Debian package provides a ZWO USB rule. Use the vendor or distribution
rules for other devices.
