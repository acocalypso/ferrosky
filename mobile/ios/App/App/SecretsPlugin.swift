// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import Capacitor
import Foundation
import Security

/// Keeps access tokens in the keychain of this device. They are part of no backup.
@objc(SecretsPlugin)
public class SecretsPlugin: CAPPlugin, CAPBridgedPlugin {
    public let identifier = "SecretsPlugin"
    public let jsName = "Secrets"
    public let pluginMethods: [CAPPluginMethod] = [
        CAPPluginMethod(name: "get", returnType: CAPPluginReturnPromise),
        CAPPluginMethod(name: "set", returnType: CAPPluginReturnPromise)
    ]

    private static func query(_ name: String) -> [CFString: Any] {
        [
            kSecClass: kSecClassGenericPassword,
            kSecAttrService: "ferrosky-secrets",
            kSecAttrAccount: name
        ]
    }

    /// Resolves with `value`, or null when nothing readable is stored.
    @objc func get(_ call: CAPPluginCall) {
        guard let name = call.getString("name") else {
            call.reject("name is missing")
            return
        }
        var query = Self.query(name)
        query[kSecReturnData] = true
        var item: CFTypeRef?
        switch SecItemCopyMatching(query as CFDictionary, &item) {
        case errSecSuccess:
            let value = (item as? Data).flatMap { String(data: $0, encoding: .utf8) }
            call.resolve(["value": value ?? NSNull()])
        case errSecItemNotFound:
            call.resolve(["value": NSNull()])
        case let status:
            call.reject("the keychain answered \(status)")
        }
    }

    /// Stores `value`; without one the entry is removed.
    @objc func set(_ call: CAPPluginCall) {
        guard let name = call.getString("name") else {
            call.reject("name is missing")
            return
        }
        let query = Self.query(name)
        var status = SecItemDelete(query as CFDictionary)
        if status == errSecItemNotFound {
            status = errSecSuccess
        }
        if status == errSecSuccess, let value = call.getString("value") {
            var item = query
            item[kSecValueData] = Data(value.utf8)
            item[kSecAttrAccessible] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
            status = SecItemAdd(item as CFDictionary, nil)
        }
        if status == errSecSuccess {
            call.resolve()
        } else {
            call.reject("the keychain answered \(status)")
        }
    }
}
