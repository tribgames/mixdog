package io.mixdog.app;

import android.content.ClipData;
import android.content.ClipDescription;
import android.content.ClipboardManager;
import android.content.ContentResolver;
import android.net.Uri;
import android.util.Base64;
import android.webkit.MimeTypeMap;
import android.webkit.WebView;
import androidx.core.util.Pair;
import androidx.core.view.ContentInfoCompat;
import androidx.core.view.ViewCompat;
import java.io.ByteArrayOutputStream;
import java.io.InputStream;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import org.json.JSONObject;

/**
 * Images the user hands the page from outside it: the one a keyboard offers from the clipboard, a
 * drop, and the clipboard's image on the page's own request. Each reaches the page as a
 * `mixdognativeimage` window event (shared/native-app.ts `NativeImageEvent`), which the composer
 * attaches like a chosen file. Text goes on to the WebView untouched.
 */
final class MixdogImagePaste {
  static final String EVENT = "mixdognativeimage";
  private static final String[] TYPES = {"image/*"};

  /** Runs a script in the page (MixdogNativeHost.evaluate). */
  interface Page {
    void evaluate(String script);
  }

  private final MainActivity activity;
  private final Page page;
  private final ExecutorService reader = Executors.newSingleThreadExecutor();

  MixdogImagePaste(MainActivity activity, Page page) {
    this.activity = activity;
    this.page = page;
  }

  void attach(WebView webView) {
    ViewCompat.setOnReceiveContentListener(
        webView,
        TYPES,
        (view, payload) -> {
          Pair<ContentInfoCompat, ContentInfoCompat> split =
              payload.partition(item -> item.getUri() != null);
          if (split.first != null) deliver(split.first.getClip());
          return split.second;
        });
  }

  void close() {
    reader.shutdown();
  }

  /** Whether the clipboard holds an image. Reads its description alone: nothing is pasted. */
  boolean clipboardHasImage() {
    ClipboardManager clipboard = activity.getSystemService(ClipboardManager.class);
    ClipDescription description = clipboard == null ? null : clipboard.getPrimaryClipDescription();
    return description != null && description.hasMimeType("image/*");
  }

  /** The clipboard's images go to the page; false when it holds none. */
  boolean pasteClipboard() {
    ClipboardManager clipboard = activity.getSystemService(ClipboardManager.class);
    ClipData clip = clipboard == null ? null : clipboard.getPrimaryClip();
    return clip != null && deliver(clip);
  }

  /**
   * Each image of `clip` is opened here, while the grant that came with it holds, and read off the
   * UI thread. False when none of its items is an image that opens.
   */
  private boolean deliver(ClipData clip) {
    ContentResolver resolver = activity.getContentResolver();
    boolean any = false;
    for (int i = 0; i < clip.getItemCount(); i++) {
      Uri uri = clip.getItemAt(i).getUri();
      String type = uri == null ? null : resolver.getType(uri);
      if (type == null || !type.startsWith("image/")) continue;
      InputStream stream;
      try {
        stream = resolver.openInputStream(uri);
      } catch (Exception e) {
        continue;
      }
      if (stream == null) continue;
      any = true;
      reader.execute(() -> send(stream, type));
    }
    return any;
  }

  private void send(InputStream stream, String type) {
    try (InputStream in = stream) {
      ByteArrayOutputStream bytes = new ByteArrayOutputStream();
      byte[] block = new byte[64 * 1024];
      for (int read = in.read(block); read != -1; read = in.read(block)) bytes.write(block, 0, read);
      String extension = MimeTypeMap.getSingleton().getExtensionFromMimeType(type);
      JSONObject detail =
          new JSONObject()
              .put("name", "image." + (extension == null ? "png" : extension))
              .put("type", type)
              .put("data", Base64.encodeToString(bytes.toByteArray(), Base64.NO_WRAP));
      page.evaluate(
          "window.dispatchEvent(new CustomEvent('" + EVENT + "',{detail:" + detail + "}))");
    } catch (Exception ignored) {
      // The image could not be read: nothing is attached.
    }
  }
}
