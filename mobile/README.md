# Ferrosky mobile app

The Android and iOS app is the [web interface](../web) in a [Capacitor](https://capacitorjs.com) shell. It is
under development and not released. The app brings its own pages and uses only the public API of a daemon that the
user chooses; the first device sets the password there and further ones sign in with it
(see [docs/WEB.md](../docs/WEB.md)).

```sh
npm ci --prefix ../web && npm ci
npm run sync                              # builds the pages (vite mode "app") and copies them into both projects
cd android && ./gradlew assembleDebug     # needs JDK 21 or newer and the Android SDK 37
```

The iOS project needs macOS with Xcode 16 or newer. Run `npm run sync` first: it points the Swift packages of the
plugins to `node_modules`. Then open `ios/App/App.xcodeproj`, choose your team and run it on the phone.

`npm run bundle` packs the pages as `ferrosky-app-<version>-shell<n>.zip`. The app offers the bundle of a GitHub
release as an update when its shell number matches; a new shell needs a new app.
