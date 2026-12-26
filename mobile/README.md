# Ferrosky mobile app

The Android and iOS app is the [web interface](../web) in a [Capacitor](https://capacitorjs.com) shell. It is
under development and not released. The app brings its own pages and uses only the public API of a daemon that the
user chooses; it always needs a token (pairing). See [docs/WEB.md](../docs/WEB.md) for pairing.

```sh
npm ci --prefix ../web && npm ci
npm run sync                              # builds the pages (vite mode "app") and copies them into both projects
cd android && ./gradlew assembleDebug     # needs JDK 21 or newer and the Android SDK 37
```

The iOS project needs macOS with Xcode. It has not been built yet.
