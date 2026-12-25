package io.mixdog.app;

import android.content.Context;
import android.content.SharedPreferences;
import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import android.util.Base64;
import java.security.KeyStore;
import java.security.SecureRandom;
import java.util.HashSet;
import java.util.Set;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import javax.crypto.Cipher;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;

/**
 * The key of each saved PC for the view the web app stores of it (remote-stored-view-vault.ts): 32
 * random bytes, on disk only wrapped (AES-256-GCM) by a non-exportable Android Keystore key. A PC
 * that leaves the saved list loses its key, and what was stored under it cannot be read again.
 */
final class MixdogViewKeys {
  private static final String WRAP_ALIAS = "mixdog_view_wrap_v1";
  private static final String PREFS = "mixdog_stored_view_keys";
  private static final int KEY_BYTES = 32;
  private static final int IV_BYTES = 12;
  // The Keystore answers from another process, tens of milliseconds at times; calls keep their order.
  private static final ExecutorService WORK = Executors.newSingleThreadExecutor();

  interface Reply {
    void answer(String result);
  }

  private MixdogViewKeys() {}

  static boolean handles(String method) {
    return "getStoredViewKey".equals(method) || "dropStoredViewKey".equals(method);
  }

  /** `origin`: the calling page's, as the WebView names it. The answer comes from another thread. */
  static void handle(Context context, String method, String origin, String hostId, Reply reply) {
    Context app = context.getApplicationContext();
    WORK.execute(
        () -> {
          String name = StoredViewHosts.keyOf(origin, hostId, MixdogOrigins.pcs(app));
          if ("dropStoredViewKey".equals(method)) {
            if (name != null) prefs(app).edit().remove(name).commit();
            reply.answer(name == null ? "false" : "true");
            return;
          }
          String key = name == null ? null : key(app, name);
          reply.answer(key == null ? "null" : "\"" + key + "\"");
        });
  }

  /** Drops the key of every PC not in the saved list. */
  static void keepOnly(Context context, Set<String> pcs) {
    Context app = context.getApplicationContext();
    Set<String> saved = pcs == null ? null : new HashSet<>(pcs);
    WORK.execute(
        () -> {
          SharedPreferences.Editor edit = prefs(app).edit();
          for (String name : StoredViewHosts.forgotten(prefs(app).getAll().keySet(), saved))
            edit.remove(name);
          edit.commit();
        });
  }

  private static SharedPreferences prefs(Context app) {
    return app.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
  }

  /** Base64, or null when the Keystore is unusable. */
  private static String key(Context app, String name) {
    try {
      byte[] held = unwrap(prefs(app).getString(name, ""));
      if (held != null) return Base64.encodeToString(held, Base64.NO_WRAP);
      byte[] made = new byte[KEY_BYTES];
      new SecureRandom().nextBytes(made);
      Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
      cipher.init(Cipher.ENCRYPT_MODE, wrapKey());
      byte[] sealed = cipher.doFinal(made);
      byte[] blob = new byte[IV_BYTES + sealed.length];
      System.arraycopy(cipher.getIV(), 0, blob, 0, IV_BYTES);
      System.arraycopy(sealed, 0, blob, IV_BYTES, sealed.length);
      boolean kept =
          prefs(app).edit().putString(name, Base64.encodeToString(blob, Base64.NO_WRAP)).commit();
      return kept ? Base64.encodeToString(made, Base64.NO_WRAP) : null;
    } catch (Exception e) {
      return null;
    }
  }

  /** Null for none, and for one its Keystore key no longer opens: another is made then. */
  private static byte[] unwrap(String wrapped) {
    if (wrapped.isEmpty()) return null;
    try {
      byte[] blob = Base64.decode(wrapped, Base64.NO_WRAP);
      Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
      cipher.init(Cipher.DECRYPT_MODE, wrapKey(), new GCMParameterSpec(128, blob, 0, IV_BYTES));
      return cipher.doFinal(blob, IV_BYTES, blob.length - IV_BYTES);
    } catch (Exception e) {
      return null;
    }
  }

  private static SecretKey wrapKey() throws Exception {
    KeyStore store = KeyStore.getInstance("AndroidKeyStore");
    store.load(null);
    if (store.containsAlias(WRAP_ALIAS)) return (SecretKey) store.getKey(WRAP_ALIAS, null);
    KeyGenerator generator =
        KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore");
    generator.init(
        new KeyGenParameterSpec.Builder(
                WRAP_ALIAS, KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT)
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .setKeySize(256)
            .build());
    return generator.generateKey();
  }
}
