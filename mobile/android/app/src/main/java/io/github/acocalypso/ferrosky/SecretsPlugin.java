// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
package io.github.acocalypso.ferrosky;

import android.content.Context;
import android.content.SharedPreferences;
import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import android.util.Base64;
import com.getcapacitor.JSObject;
import com.getcapacitor.Plugin;
import com.getcapacitor.PluginCall;
import com.getcapacitor.PluginMethod;
import com.getcapacitor.annotation.CapacitorPlugin;
import java.nio.charset.StandardCharsets;
import java.security.GeneralSecurityException;
import java.security.KeyStore;
import java.util.Arrays;
import javax.crypto.Cipher;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;

/** Keeps access tokens encrypted with a key that never leaves the Android Keystore. */
@CapacitorPlugin(name = "Secrets")
public class SecretsPlugin extends Plugin {

    private static final String STORE = "AndroidKeyStore";
    private static final String KEY_ALIAS = "ferrosky-secrets";
    private static final String CIPHER = "AES/GCM/NoPadding";
    private static final int IV_BYTES = 12;
    private static final int TAG_BITS = 128;

    /** Resolves with {@code value}, or null when nothing readable is stored. */
    @PluginMethod
    public void get(PluginCall call) {
        String name = call.getString("name");
        if (name == null) {
            call.reject("name is missing");
            return;
        }
        String stored = preferences().getString(name, null);
        String value = null;
        if (stored != null) {
            try {
                value = decrypt(name, stored);
            } catch (Exception e) {
                // The key is gone (for example after a restore): the user pairs again.
                preferences().edit().remove(name).apply();
            }
        }
        call.resolve(new JSObject().put("value", value == null ? JSObject.NULL : value));
    }

    /** Stores {@code value}; without one the entry is removed. */
    @PluginMethod
    public void set(PluginCall call) {
        String name = call.getString("name");
        if (name == null) {
            call.reject("name is missing");
            return;
        }
        String value = call.getString("value");
        try {
            SharedPreferences.Editor editor = preferences().edit();
            if (value == null) {
                editor.remove(name);
            } else {
                editor.putString(name, encrypt(name, value));
            }
            if (editor.commit()) {
                call.resolve();
            } else {
                call.reject("the secret could not be written");
            }
        } catch (Exception e) {
            call.reject("the secret could not be stored", e);
        }
    }

    private SharedPreferences preferences() {
        return getContext().getSharedPreferences("secrets", Context.MODE_PRIVATE);
    }

    private static SecretKey key() throws Exception {
        KeyStore store = KeyStore.getInstance(STORE);
        store.load(null);
        if (store.getKey(KEY_ALIAS, null) instanceof SecretKey existing) {
            return existing;
        }
        KeyGenerator generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, STORE);
        generator.init(
            new KeyGenParameterSpec.Builder(KEY_ALIAS, KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .build()
        );
        return generator.generateKey();
    }

    private static String encrypt(String name, String value) throws Exception {
        Cipher cipher = Cipher.getInstance(CIPHER);
        cipher.init(Cipher.ENCRYPT_MODE, key());
        cipher.updateAAD(name.getBytes(StandardCharsets.UTF_8));
        byte[] iv = cipher.getIV();
        byte[] text = cipher.doFinal(value.getBytes(StandardCharsets.UTF_8));
        byte[] all = Arrays.copyOf(iv, iv.length + text.length);
        System.arraycopy(text, 0, all, iv.length, text.length);
        return Base64.encodeToString(all, Base64.NO_WRAP);
    }

    private static String decrypt(String name, String stored) throws Exception {
        byte[] all = Base64.decode(stored, Base64.NO_WRAP);
        if (all.length <= IV_BYTES) {
            throw new GeneralSecurityException("damaged entry");
        }
        Cipher cipher = Cipher.getInstance(CIPHER);
        cipher.init(Cipher.DECRYPT_MODE, key(), new GCMParameterSpec(TAG_BITS, all, 0, IV_BYTES));
        cipher.updateAAD(name.getBytes(StandardCharsets.UTF_8));
        return new String(cipher.doFinal(all, IV_BYTES, all.length - IV_BYTES), StandardCharsets.UTF_8);
    }
}
