package io.mixdog.app;

import android.content.Context;
import android.content.SharedPreferences;
import java.util.HashSet;
import java.util.Set;

/** The paired relay origins and PC ids the bundled pairing screen last reported (persisted). */
final class MixdogOrigins {
  private static final String PREFS = "mixdog_origins";
  private static final String SAVED = "saved";
  private static final String HOST_IDS = "host_ids";
  private static final String PCS = "pcs";
  private static final String PENDING_LAUNCH = "pending_launch";

  private MixdogOrigins() {}

  private static SharedPreferences prefs(Context context) {
    return context.getApplicationContext().getSharedPreferences(PREFS, Context.MODE_PRIVATE);
  }

  static Set<String> saved(Context context) {
    return OriginPolicy.sanitize(prefs(context).getStringSet(SAVED, new HashSet<>()));
  }

  /** Null when the pairing screen never reported ids. */
  static Set<String> hostIds(Context context) {
    return prefs(context).getStringSet(HOST_IDS, null);
  }

  /** The saved PCs' links; null when the pairing screen never reported them. */
  static Set<String> pcs(Context context) {
    return prefs(context).getStringSet(PCS, null);
  }

  /** Null hostIds or pcs (an older pairing screen) drops the stored ones: a stale list would mute a newly paired PC. On disk
   *  before it returns: a push that comes after the app was ended reads it there. */
  static void save(Context context, Set<String> origins, Set<String> hostIds, Set<String> pcs) {
    prefs(context)
        .edit()
        .putStringSet(SAVED, new HashSet<>(origins))
        .putStringSet(HOST_IDS, hostIds)
        .putStringSet(PCS, pcs)
        .commit();
  }

  /** The PC a launch opened by itself that has not connected since; empty for none. */
  static String pendingLaunch(Context context) {
    return prefs(context).getString(PENDING_LAUNCH, "");
  }

  /** On disk before it returns: the next launch reads it after the app was ended at any point. */
  static void setPendingLaunch(Context context, String hostId) {
    if (hostId.equals(pendingLaunch(context))) return;
    prefs(context).edit().putString(PENDING_LAUNCH, hostId).commit();
  }

  static boolean isAllowed(Context context, String url) {
    return OriginPolicy.isAllowed(url, saved(context));
  }
}
