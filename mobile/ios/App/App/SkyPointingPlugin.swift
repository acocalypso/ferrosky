// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import Capacitor
import CoreLocation
import CoreMotion
import Foundation

/// Tells the page where the back camera points, for the sky map. The position of the phone is
/// only used by iOS itself, to turn magnetic into geographic north.
@objc(SkyPointingPlugin)
public class SkyPointingPlugin: CAPPlugin, CAPBridgedPlugin, CLLocationManagerDelegate {
    public let identifier = "SkyPointingPlugin"
    public let jsName = "SkyPointing"
    public let pluginMethods: [CAPPluginMethod] = [
        CAPPluginMethod(name: "start", returnType: CAPPluginReturnPromise),
        CAPPluginMethod(name: "stop", returnType: CAPPluginReturnPromise)
    ]

    private let motion = CMMotionManager()
    private var location: CLLocationManager?
    /// The page that waits for the answer to the permission question.
    private var waiting: CAPPluginCall?
    private var accuracyDeg: Double?

    @objc func start(_ call: CAPPluginCall) {
        DispatchQueue.main.async {
            self.waiting?.resolve(["granted": false])
            self.waiting = call
            let location = self.location ?? CLLocationManager()
            self.location = location
            // Setting the delegate reports the current permission.
            location.delegate = self
            if location.authorizationStatus == .notDetermined {
                location.requestWhenInUseAuthorization()
            } else {
                self.begin()
            }
        }
    }

    @objc func stop(_ call: CAPPluginCall) {
        DispatchQueue.main.async {
            self.end()
            call.resolve()
        }
    }

    public func locationManagerDidChangeAuthorization(_ manager: CLLocationManager) {
        if manager.authorizationStatus != .notDetermined {
            begin()
        }
    }

    public func locationManager(_ manager: CLLocationManager, didUpdateHeading heading: CLHeading) {
        accuracyDeg = heading.headingAccuracy < 0 ? nil : heading.headingAccuracy
    }

    /// Runs once per `start`, after the question was answered. Without the position the compass
    /// still works, with magnetic north.
    private func begin() {
        guard let call = waiting, let location else { return }
        waiting = nil
        call.resolve(["granted": true])
        let allowed = [.authorizedWhenInUse, .authorizedAlways].contains(location.authorizationStatus)
        let frames = CMMotionManager.availableAttitudeReferenceFrames()
        let trueNorth = allowed && frames.contains(.xTrueNorthZVertical)
        guard motion.isDeviceMotionAvailable, trueNorth || frames.contains(.xMagneticNorthZVertical) else {
            notifyListeners("problem", data: ["reason": "unavailable"])
            return
        }
        if trueNorth {
            // iOS needs a recent position for geographic north.
            location.desiredAccuracy = kCLLocationAccuracyThreeKilometers
            location.startUpdatingLocation()
        }
        location.startUpdatingHeading()
        motion.showsDeviceMovementDisplay = true
        motion.deviceMotionUpdateInterval = 1.0 / 30.0
        motion.startDeviceMotionUpdates(
            using: trueNorth ? .xTrueNorthZVertical : .xMagneticNorthZVertical, to: .main
        ) { [weak self] data, error in
            guard let self else { return }
            if let data {
                self.report(data.attitude.rotationMatrix, trueNorth: trueNorth)
            } else if error != nil {
                self.end()
                self.notifyListeners("problem", data: ["reason": "failed"])
            }
        }
    }

    /// The matrix turns the reference frame (x north, y west, z up) into the one of the phone, so
    /// its third row is the direction of the screen; the camera looks the other way.
    private func report(_ matrix: CMRotationMatrix, trueNorth: Bool) {
        let north = -matrix.m31
        let east = matrix.m32
        let altitude = asin(max(-1, min(1, -matrix.m33))) * 180 / .pi
        let azimuth = atan2(east, north) * 180 / .pi
        notifyListeners("pointing", data: [
            "azimuthDeg": azimuth < 0 ? azimuth + 360 : azimuth,
            "altitudeDeg": altitude,
            "accuracyDeg": accuracyDeg ?? NSNull(),
            "trueNorth": trueNorth
        ])
    }

    private func end() {
        motion.stopDeviceMotionUpdates()
        location?.stopUpdatingHeading()
        location?.stopUpdatingLocation()
        waiting?.resolve(["granted": false])
        waiting = nil
        accuracyDeg = nil
    }

    // Capacitor turns `load` into the place for set-up; the app stops the sensors in the background.
    override public func load() {
        NotificationCenter.default.addObserver(
            forName: UIApplication.didEnterBackgroundNotification, object: nil, queue: .main
        ) { [weak self] _ in
            guard let self, self.motion.isDeviceMotionActive else { return }
            self.end()
            self.notifyListeners("problem", data: ["reason": "failed"])
        }
    }
}
