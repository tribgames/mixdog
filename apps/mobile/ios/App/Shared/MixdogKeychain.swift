import CryptoKit
import Foundation
import Security

/// The per-install P-256 key pair for native push. The private key lives only
/// in the Keychain, in an access group shared by the app and its Notification
/// Service Extension (Info.plist `MixdogKeychainGroup` =
/// `$(AppIdentifierPrefix)io.mixdog.app.shared`), readable after first unlock
/// so the extension can decrypt while the phone is locked, and never synced
/// or migrated off this device.
enum MixdogKeychain {
    private static let service = "io.mixdog.native-push"
    private static let account = "device-key-v1"

    private static var accessGroup: String? {
        Bundle.main.object(forInfoDictionaryKey: "MixdogKeychainGroup") as? String
    }

    private static func query() -> [String: Any] {
        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
        ]
        if let group = accessGroup, !group.isEmpty { query[kSecAttrAccessGroup as String] = group }
        return query
    }

    private static func load() -> P256.KeyAgreement.PrivateKey? {
        var request = query()
        request[kSecReturnData as String] = true
        request[kSecMatchLimit as String] = kSecMatchLimitOne
        var result: AnyObject?
        guard SecItemCopyMatching(request as CFDictionary, &result) == errSecSuccess,
              let data = result as? Data
        else { return nil }
        return try? P256.KeyAgreement.PrivateKey(rawRepresentation: data)
    }

    /// Existing key, or a freshly generated one stored before it is returned.
    static func privateKey() -> P256.KeyAgreement.PrivateKey? {
        if let existing = load() { return existing }
        let key = P256.KeyAgreement.PrivateKey()
        var item = query()
        item[kSecValueData as String] = key.rawRepresentation
        item[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        let status = SecItemAdd(item as CFDictionary, nil)
        if status == errSecSuccess { return key }
        // Another process (the extension) may have raced us to create it.
        return load()
    }

    /// Uncompressed public key (65 bytes), base64url.
    static func publicKey() -> String {
        guard let key = privateKey() else { return "" }
        return NativePushCrypto.base64URLEncode(key.publicKey.x963Representation)
    }

    /// The saved PCs' ids, beside the key: the group is the one storage the app and its extension share.
    private static func hostIdsQuery() -> [String: Any] {
        var item = query()
        item[kSecAttrAccount as String] = "saved-pc-ids-v1"
        return item
    }

    /// The old list goes first: if the new one cannot be stored there is none, and every push is shown.
    static func saveHostIds(_ ids: [String]?) {
        var item = hostIdsQuery()
        SecItemDelete(item as CFDictionary)
        guard let ids, let data = try? JSONEncoder().encode(ids) else { return }
        item[kSecValueData as String] = data
        item[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        SecItemAdd(item as CFDictionary, nil)
    }

    /// False only for a PC the stored list does not name; a push that names none (an older PC), or
    /// with no list to read, is shown.
    static func showsPush(from hostId: String?) -> Bool {
        guard let hostId, !hostId.isEmpty else { return true }
        var request = hostIdsQuery()
        request[kSecReturnData as String] = true
        request[kSecMatchLimit as String] = kSecMatchLimitOne
        var result: AnyObject?
        guard SecItemCopyMatching(request as CFDictionary, &result) == errSecSuccess,
              let data = result as? Data,
              let ids = try? JSONDecoder().decode([String].self, from: data)
        else { return true }
        return ids.contains(hostId.lowercased())
    }

    // MARK: - Stored view keys

    // The key of each saved PC for the view the web app stores of it (remote-stored-view-vault.ts): 32 random bytes, the
    // app's own (no access group), readable only while the phone is unlocked, never synced or migrated off this device.
    // UNBUILT / UNVERIFIED: written on a PC that cannot build the iOS app.
    private static let viewService = "io.mixdog.stored-view"

    private static func viewKeyQuery(_ hostId: String?) -> [String: Any] {
        var item: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: viewService,
        ]
        if let hostId { item[kSecAttrAccount as String] = hostId.lowercased() }
        return item
    }

    /// Base64; nil for a PC not in the saved list, or without a usable Keychain.
    static func viewKey(for hostId: String) -> String? {
        var saved = hostIdsQuery()
        saved[kSecReturnData as String] = true
        saved[kSecMatchLimit as String] = kSecMatchLimitOne
        var list: AnyObject?
        guard !hostId.isEmpty,
              SecItemCopyMatching(saved as CFDictionary, &list) == errSecSuccess,
              let data = list as? Data,
              let ids = try? JSONDecoder().decode([String].self, from: data),
              ids.contains(where: { $0.lowercased() == hostId.lowercased() })
        else { return nil }
        var request = viewKeyQuery(hostId)
        request[kSecReturnData as String] = true
        request[kSecMatchLimit as String] = kSecMatchLimitOne
        var held: AnyObject?
        if SecItemCopyMatching(request as CFDictionary, &held) == errSecSuccess, let key = held as? Data {
            return key.base64EncodedString()
        }
        var made = Data(count: 32)
        let filled = made.withUnsafeMutableBytes { buffer in
            SecRandomCopyBytes(kSecRandomDefault, buffer.count, buffer.baseAddress!)
        }
        guard filled == errSecSuccess else { return nil }
        var item = viewKeyQuery(hostId)
        item[kSecValueData as String] = made
        item[kSecAttrAccessible as String] = kSecAttrAccessibleWhenUnlockedThisDeviceOnly
        return SecItemAdd(item as CFDictionary, nil) == errSecSuccess ? made.base64EncodedString() : nil
    }

    static func dropViewKey(for hostId: String) {
        SecItemDelete(viewKeyQuery(hostId) as CFDictionary)
    }

    /// Drops the key of every PC not in the saved list.
    static func keepViewKeys(of hostIds: [String]?) {
        var request = viewKeyQuery(nil)
        request[kSecReturnAttributes as String] = true
        request[kSecMatchLimit as String] = kSecMatchLimitAll
        var result: AnyObject?
        guard SecItemCopyMatching(request as CFDictionary, &result) == errSecSuccess,
              let items = result as? [[String: Any]]
        else { return }
        let saved = Set((hostIds ?? []).map { $0.lowercased() })
        for item in items {
            guard let account = item[kSecAttrAccount as String] as? String, !saved.contains(account) else { continue }
            dropViewKey(for: account)
        }
    }
}
