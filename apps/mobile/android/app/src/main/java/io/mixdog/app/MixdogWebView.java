package io.mixdog.app;

import android.content.Context;
import android.util.AttributeSet;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputConnection;
import androidx.core.view.ViewCompat;
import androidx.core.view.inputmethod.EditorInfoCompat;
import androidx.core.view.inputmethod.InputConnectionCompat;
import com.getcapacitor.CapacitorWebView;

/**
 * The app's WebView. A keyboard offers the image the user copied only to a field that says it takes
 * images, and a WebView says so for no text field of a page: this one names the types its
 * receive-content listener takes (MixdogImagePaste) and hands the keyboard's image to it.
 */
public class MixdogWebView extends CapacitorWebView {
  public MixdogWebView(Context context, AttributeSet attrs) {
    super(context, attrs);
  }

  @Override
  public InputConnection onCreateInputConnection(EditorInfo outAttrs) {
    InputConnection connection = super.onCreateInputConnection(outAttrs);
    String[] types = ViewCompat.getOnReceiveContentMimeTypes(this);
    if (connection == null || types == null) return connection;
    EditorInfoCompat.setContentMimeTypes(outAttrs, types);
    return InputConnectionCompat.createWrapper(this, connection, outAttrs);
  }
}
