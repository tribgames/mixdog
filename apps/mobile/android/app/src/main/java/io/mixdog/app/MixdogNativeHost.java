package io.mixdog.app;

import android.Manifest;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.net.Uri;
import android.os.Build;
import android.os.Looper;
import android.os.Process;
import android.os.SystemClock;
import android.provider.Settings;
import android.webkit.WebView;
import androidx.core.app.ActivityCompat;
import androidx.core.app.NotificationManagerCompat;
import androidx.core.content.ContextCompat;
import androidx.webkit.JavaScriptReplyProxy;
import androidx.webkit.WebMessageCompat;
import androidx.webkit.WebViewCompat;
import androidx.webkit.WebViewFeature;
import com.google.firebase.FirebaseApp;
import com.google.firebase.messaging.FirebaseMessaging;
import java.lang.ref.WeakReference;
import java.util.ArrayList;
import java.util.Collections;
import java.util.HashSet;
import java.util.List;
import java.util.Set;
import org.json.JSONArray;
import org.json.JSONObject;
import org.json.JSONTokener;

/**
 * `window.MixdogNativeHost` (shared/native-app.ts reads it): an AndroidX WebMessageListener, so it
 * exists only in pages whose origin matches the rules (bundled pairing screen + saved relay
 * origins) and every message is checked again against that allow-list, main frame only. Anything
 * else gets nothing. Messages are JSON `{id, method, args}`; replies `{id, result}`. Slow work
 * (permission prompt, token fetch) finishes later and fires `mixdognativepush`.
 */
public final class MixdogNativeHost implements WebViewCompat.WebMessageListener {
  static final int PERMISSION_REQUEST = 4711;
  static final String NAME = "MixdogNativeHost";
  static final String EVENT_BACKGROUND = "mixdognativebackground";
  static final String EVENT_FOREGROUND = "mixdognativeforeground";
  static final String EVENT_NETWORK = "mixdognativenetwork";
  static final String EVENT_DICTATION = "mixdognativedictation";
  private static WeakReference<MixdogNativeHost> current = new WeakReference<>(null);
  // Handed to the page's start timing (takeLaunchTimes), each once per process; touched on the UI thread only.
  private static boolean processStartTaken;
  private static long pickerLeftAt;

  private final MainActivity activity;
  private final MixdogAppUpdater updater;
  private final MixdogFileSave fileSave;
  private final MixdogDictation dictation;
  private final MixdogImagePaste imagePaste;
  private boolean backgrounded;
  // One token per loaded page: file-save handles belong to the page that began
  // them and die when the WebView navigates (touched on the UI thread only).
  private Object pageEpoch = new Object();

  MixdogNativeHost(MainActivity activity) {
    this.activity = activity;
    this.updater = new MixdogAppUpdater(activity, () -> dispatch("mixdognativeupdate"));
    this.fileSave = new MixdogFileSave(activity);
    this.dictation =
        new MixdogDictation(
            activity,
            detail ->
                evaluate(
                    "window.dispatchEvent(new CustomEvent('"
                        + EVENT_DICTATION
                        + "',{detail:"
                        + detail
                        + "}))"));
    this.imagePaste = new MixdogImagePaste(activity, this::evaluate);
    current = new WeakReference<>(this);
  }

  /**
   * The activity came back to the foreground (settings / installer closed, or returning from
   * background/lock).
   */
  void onResume() {
    updater.onResume();
    fileSave.onResume();
    if (backgrounded) {
      backgrounded = false;
      dictation.onForeground();
      dispatch(EVENT_FOREGROUND);
    }
    // The notification permission may have changed in system settings.
    fireEvent();
  }

  /** The activity left the foreground: the updater's check timer stops. */
  void onPause() {
    updater.onPause();
  }

  /**
   * The activity went to background or the screen locked: a take ends, then the page is told to
   * suspend the socket at once, which a take still on its way to text holds open.
   */
  void onBackground() {
    if (backgrounded) return;
    backgrounded = true;
    dictation.onBackground();
    dispatch(EVENT_BACKGROUND);
  }

  /** The active default network changed while the app is on screen. */
  void onNetworkChanged() {
    dispatch(EVENT_NETWORK);
  }

  /** This app's notification settings; the app's details page when the device has none. */
  private boolean openNotificationSettings() {
    Intent settings =
        new Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS)
            .putExtra(Settings.EXTRA_APP_PACKAGE, activity.getPackageName());
    Intent details =
        new Intent(
            Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
            Uri.parse("package:" + activity.getPackageName()));
    for (Intent intent : new Intent[] {settings, details}) {
      try {
        activity.startActivity(intent);
        return true;
      } catch (Exception ignored) {
        // Not available here: try the next one.
      }
    }
    return false;
  }

  /**
   * An http(s) page in the device's browser. A native intent needs no user gesture, unlike the
   * page's window.open after an await (sign-in links open once the server answered).
   */
  private boolean openExternalUrl(String url) {
    if (!NavigationPolicy.isExternalWebUrl(url)) return false;
    try {
      activity.startActivity(
          new Intent(Intent.ACTION_VIEW, Uri.parse(url)).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
      return true;
    } catch (Exception e) {
      return false;
    }
  }

  void onDestroy() {
    updater.close();
    fileSave.onDestroy();
    dictation.close();
    imagePaste.close();
  }

  /** The WebView started loading a page (UI thread): the previous page's save handles end. */
  static void pageStarted() {
    MixdogNativeHost host = current.get();
    if (host == null) return;
    Object previous = host.pageEpoch;
    host.pageEpoch = new Object();
    host.fileSave.release(previous);
    host.dictation.reset();
  }

  /**
   * Register once, before the first page load. Removing and re-adding a listener on a live page
   * invalidates every reply proxy of that frame, including Capacitor's bridge, and the next plugin
   * reply crashes the WebView natively. So the injection rule is every origin, and the allow-list
   * (bundled screen + saved relays, main frame) is enforced per message in onPostMessage;
   * navigation is limited by MixdogWebViewClient.
   */
  void register(WebView webView) {
    if (webView == null) return;
    imagePaste.attach(webView);
    if (!WebViewFeature.isFeatureSupported(WebViewFeature.WEB_MESSAGE_LISTENER)) return;
    WebViewCompat.addWebMessageListener(webView, NAME, Collections.singleton("*"), this);
  }

  @Override
  public void onPostMessage(
      WebView view,
      WebMessageCompat message,
      Uri sourceOrigin,
      boolean isMainFrame,
      JavaScriptReplyProxy replyProxy) {
    String origin = OriginPolicy.originOf(sourceOrigin.toString());
    if (!isMainFrame || !OriginPolicy.isAllowed(origin, MixdogOrigins.saved(activity))) return;
    try {
      JSONObject request = new JSONObject(message.getData());
      JSONObject args = request.optJSONObject("args");
      int id = request.getInt("id");
      String method = request.getString("method");
      JSONObject safeArgs = args == null ? new JSONObject() : args;
      if (MixdogFileSave.handles(method)) {
        // Storage work runs off the UI thread; the reply arrives when it is done.
        fileSave.handle(
            method,
            safeArgs,
            pageEpoch,
            result -> activity.runOnUiThread(() -> reply(replyProxy, id, result)));
        return;
      }
      if (MixdogDictation.handles(method)) {
        dictation.handle(
            method,
            safeArgs,
            result -> activity.runOnUiThread(() -> reply(replyProxy, id, result)));
        return;
      }
      if (MixdogViewKeys.handles(method)) {
        MixdogViewKeys.handle(
            activity,
            method,
            origin,
            safeArgs.optString("hostId", ""),
            result -> activity.runOnUiThread(() -> reply(replyProxy, id, result)));
        return;
      }
      reply(replyProxy, id, handle(method, safeArgs, OriginPolicy.isBundled(origin)));
    } catch (Exception ignored) {
      // Malformed message: no answer.
    }
  }

  private static void reply(JavaScriptReplyProxy replyProxy, int id, String result) {
    try {
      replyProxy.postMessage(
          new JSONObject()
              .put("id", id)
              .put("result", new JSONTokener(result).nextValue())
              .toString());
    } catch (Exception ignored) {
      // The page is gone.
    }
  }

  /** Tell the web app the token / permission / parked actions changed. */
  static void notifyWeb() {
    MixdogNativeHost host = current.get();
    if (host != null) host.fireEvent();
  }

  private void fireEvent() {
    dispatch("mixdognativepush");
  }

  /**
   * Fire a window event in the WebView (runs directly on the UI thread so background suspension
   * lands before the OS freezes the page).
   */
  private void dispatch(String event) {
    evaluate("window.dispatchEvent(new Event('" + event + "'))");
  }

  private void evaluate(String script) {
    WebView webView = activity.getBridge() == null ? null : activity.getBridge().getWebView();
    if (webView == null) return;
    if (Looper.myLooper() == Looper.getMainLooper()) webView.evaluateJavascript(script, null);
    else webView.post(() -> webView.evaluateJavascript(script, null));
  }

  private String permission() {
    boolean enabled = NotificationManagerCompat.from(activity).areNotificationsEnabled();
    boolean runtimeGranted =
        Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU
            || ContextCompat.checkSelfPermission(activity, Manifest.permission.POST_NOTIFICATIONS)
                == PackageManager.PERMISSION_GRANTED;
    if (enabled && runtimeGranted) return "granted";
    return MixdogPushStore.permissionAsked(activity) ? "denied" : "prompt";
  }

  private void fetchToken() {
    if (FirebaseApp.getApps(activity).isEmpty()) return; // no google-services.json in this build
    FirebaseMessaging.getInstance()
        .getToken()
        .addOnSuccessListener(token -> {
          if (token != null && !token.equals(MixdogPushStore.token(activity))) {
            MixdogPushStore.setToken(activity, token);
          }
          fireEvent();
        });
  }

  private JSONObject state() throws Exception {
    String permission = permission();
    if ("granted".equals(permission) && MixdogPushStore.token(activity).isEmpty()) fetchToken();
    return new JSONObject()
        .put("platform", "fcm")
        .put("token", MixdogPushStore.token(activity))
        .put("publicKey", MixdogKeys.publicKey(activity))
        .put("permission", permission);
  }

  void onPermissionResult() {
    fetchToken();
    fireEvent();
  }

  private static JSONObject takeLaunchTimes() throws Exception {
    JSONObject times = new JSONObject();
    if (!processStartTaken && Build.VERSION.SDK_INT >= Build.VERSION_CODES.N) {
      long age = SystemClock.elapsedRealtime() - Process.getStartElapsedRealtime();
      times.put("processStartedAt", System.currentTimeMillis() - age);
    }
    if (pickerLeftAt != 0) times.put("pickerLeftAt", pickerLeftAt);
    processStartTaken = true;
    pickerLeftAt = 0;
    return times;
  }

  private static Set<String> strings(JSONArray list) {
    if (list == null) return null;
    Set<String> out = new HashSet<>();
    for (int i = 0; i < list.length(); i++) out.add(list.optString(i));
    return out;
  }

  private String handle(String method, JSONObject args, boolean bundledPage) {
    try {
      switch (method) {
        case "setAllowedOrigins":
          // Only the bundled pairing screen may widen what can load.
          if (!bundledPage) return "false";
          JSONArray origins = args.optJSONArray("origins");
          List<String> list = new ArrayList<>();
          for (int i = 0; origins != null && i < origins.length(); i++)
            list.add(origins.optString(i));
          Set<String> hostIds = strings(args.optJSONArray("hostIds"));
          Set<String> pcs = strings(args.optJSONArray("pcs"));
          MixdogOrigins.save(activity, OriginPolicy.sanitize(list), hostIds, pcs);
          MixdogViewKeys.keepOnly(activity, pcs);
          return "true";
        case "getNativeCapabilities":
          return "{\"fileSave\":1,\"openExternal\":1}";
        case "openExternalUrl":
          return openExternalUrl(args.optString("url", "")) ? "true" : "false";
        case "getPushState":
          return state().toString();
        case "requestPush":
          if (!"granted".equals(permission())) {
            MixdogPushStore.setPermissionAsked(activity);
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
              activity.runOnUiThread(() ->
                  ActivityCompat.requestPermissions(
                      activity,
                      new String[] {Manifest.permission.POST_NOTIFICATIONS},
                      PERMISSION_REQUEST));
            }
          }
          return state().toString();
        case "openNotificationSettings":
          return openNotificationSettings() ? "true" : "false";
        case "setNotificationLabels":
          return MixdogPushStore.setLabels(
                  activity, args.optString("deny", ""), args.optString("allowOnce", ""))
              ? "true"
              : "false";
        case "peekPendingActions":
          return MixdogPushStore.peekActions(activity, args.optString("hostId", "")).toString();
        case "ackPendingAction":
          MixdogPushStore.ackAction(activity, args.optString("id", ""));
          return "true";
        case "takePendingAction":
          JSONObject action = MixdogPushStore.takeAction(activity);
          return action == null ? "null" : action.toString();
        case "getAppUpdate":
          return updater.get(args.optBoolean("check", false)).toString();
        case "startAppUpdate":
          return updater.start().toString();
        case "cancelAppUpdate":
          return updater.cancel().toString();
        case "installAppUpdate":
          return updater.install().toString();
        case "dismissAppUpdate":
          return updater.dismiss(args.optString("version", "")).toString();
        case "openAppUpdateInBrowser":
          return updater.openInBrowser() ? "true" : "false";
        case "openHostPicker":
          activity.openHostPicker();
          return "true";
        case "pickerLeft":
          if (!bundledPage) return "false";
          pickerLeftAt = System.currentTimeMillis();
          return "true";
        case "setPendingLaunch":
          if (!bundledPage) return "false";
          MixdogOrigins.setPendingLaunch(activity, args.optString("hostId", ""));
          return "true";
        case "getPendingLaunch":
          if (!bundledPage) return "null";
          return JSONObject.quote(MixdogOrigins.pendingLaunch(activity));
        case "pcConnected":
          if (args.optString("hostId", "")
              .equalsIgnoreCase(MixdogOrigins.pendingLaunch(activity))) {
            MixdogOrigins.setPendingLaunch(activity, "");
          }
          return "true";
        case "takeLaunchTimes":
          return takeLaunchTimes().toString();
        case "hasClipboardImage":
          return imagePaste.clipboardHasImage() ? "true" : "false";
        case "pasteClipboardImage":
          return imagePaste.pasteClipboard() ? "true" : "false";
        default:
          return "null";
      }
    } catch (Exception e) {
      return "null";
    }
  }
}
