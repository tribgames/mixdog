package io.mixdog.app;

import android.content.ClipData;
import android.content.ClipDescription;
import android.content.ClipboardManager;
import android.content.ContentResolver;
import android.database.Cursor;
import android.net.Uri;
import android.provider.OpenableColumns;
import android.util.Base64;
import android.util.Pair;
import android.webkit.MimeTypeMap;
import android.webkit.WebView;
import androidx.core.view.ContentInfoCompat;
import androidx.core.view.ViewCompat;
import java.io.ByteArrayOutputStream;
import java.io.InputStream;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import org.json.JSONObject;

/**
 * Images, sounds and videos the user hands the page from outside it: the one a keyboard offers from
 * the clipboard, a drop, and the clipboard's image on the page's own request. Each reaches the page
 * as a `mixdognativeimage` window event (shared/native-app.ts `NativeImageEvent`), which the
 * composer attaches like a chosen file. Text goes on to the WebView untouched.
 */
final class MixdogImagePaste {
  static final String EVENT = "mixdognativeimage";

  /** Images and every sound and video type of the composer's table (shared/media-formats.ts). */
  private static final String[] TYPES = {
    "image/*",
    "audio/*",
    "video/*",
    "application/ogg",
    "application/mp4",
    "application/x-matroska"
  };

  /**
   * One byte over the largest file the composer takes (MAX_PROMPT_FILE_BYTES): it refuses the file
   * in its own words, and no more of it is held in memory.
   */
  private static final int READ_LIMIT_BYTES = 20 * 1024 * 1024 + 1;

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

  /** The clipboard's files of `TYPES` go to the page; false when it holds none. */
  boolean pasteClipboard() {
    ClipboardManager clipboard = activity.getSystemService(ClipboardManager.class);
    ClipData clip = clipboard == null ? null : clipboard.getPrimaryClip();
    return clip != null && deliver(clip);
  }

  /**
   * Each file of `clip` is opened here, while the grant that came with it holds, and read off the
   * UI thread. False when none of its items is one of `TYPES` that opens.
   */
  private boolean deliver(ClipData clip) {
    ContentResolver resolver = activity.getContentResolver();
    boolean any = false;
    for (int i = 0; i < clip.getItemCount(); i++) {
      Uri uri = clip.getItemAt(i).getUri();
      String type = uri == null ? null : resolver.getType(uri);
      if (type == null || !taken(type)) continue;
      InputStream stream;
      try {
        stream = resolver.openInputStream(uri);
      } catch (Exception e) {
        continue;
      }
      if (stream == null) continue;
      any = true;
      String name = nameOf(resolver, uri, type);
      reader.execute(() -> send(stream, name, type));
    }
    return any;
  }

  private static boolean taken(String type) {
    for (String entry : TYPES) if (ClipDescription.compareMimeTypes(type, entry)) return true;
    return false;
  }

  /** The name a sound or video has where it comes from; an image, or a nameless one, is named by type. */
  private static String nameOf(ContentResolver resolver, Uri uri, String type) {
    boolean image = type.startsWith("image/");
    if (!image) {
      String[] columns = {OpenableColumns.DISPLAY_NAME};
      try (Cursor row = resolver.query(uri, columns, null, null, null)) {
        if (row != null && row.moveToFirst() && !row.isNull(0)) return row.getString(0);
      } catch (Exception ignored) {
        // Its provider names no file.
      }
    }
    String extension = MimeTypeMap.getSingleton().getExtensionFromMimeType(type);
    if (image) return "image." + (extension == null ? "png" : extension);
    return extension == null ? "media" : "media." + extension;
  }

  private void send(InputStream stream, String name, String type) {
    try (InputStream in = stream) {
      ByteArrayOutputStream bytes = new ByteArrayOutputStream();
      byte[] block = new byte[64 * 1024];
      int left = READ_LIMIT_BYTES;
      for (int read = in.read(block); read != -1 && left > 0; read = in.read(block)) {
        bytes.write(block, 0, Math.min(read, left));
        left -= read;
      }
      JSONObject detail =
          new JSONObject()
              .put("name", name)
              .put("type", type)
              .put("data", Base64.encodeToString(bytes.toByteArray(), Base64.NO_WRAP));
      page.evaluate(
          "window.dispatchEvent(new CustomEvent('" + EVENT + "',{detail:" + detail + "}))");
    } catch (Exception ignored) {
      // The file could not be read: nothing is attached.
    }
  }
}
