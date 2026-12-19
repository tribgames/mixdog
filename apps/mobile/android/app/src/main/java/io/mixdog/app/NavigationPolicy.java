package io.mixdog.app;

import java.util.Set;
import java.util.regex.Pattern;

/**
 * Whether a top-level (main frame) request may proceed. shouldOverrideUrlLoading is not called for
 * POST navigations, so MixdogWebViewClient applies the same rule to shouldInterceptRequest and
 * onPageStarted (final URL after redirects). Pure JDK; pinned by npm run test:java.
 */
final class NavigationPolicy {
  private static final Pattern EXTERNAL_WEB_URL =
      Pattern.compile("(?i)https?://[^\\x00-\\x20\\x7f/?#]+(?:[/?#][^\\x00-\\x20\\x7f]*)?");

  private NavigationPolicy() {}

  static boolean allowMainFrame(String url, Set<String> saved) {
    return OriginPolicy.isAllowed(url, saved);
  }

  /** An http(s) address with a host, the only kind the page may hand to the system browser. */
  static boolean isExternalWebUrl(String url) {
    return url != null && EXTERNAL_WEB_URL.matcher(url).matches();
  }
}
