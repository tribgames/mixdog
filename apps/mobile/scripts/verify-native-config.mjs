import { existsSync, readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = dirname(dirname(fileURLToPath(import.meta.url)));
const read = (path) => readFileSync(join(root, path), 'utf8');
const sliceSection = (source, startMarker, endMarker) => {
  const start = source.indexOf(startMarker);
  if (start < 0) return '';
  const end = source.indexOf(endMarker, start + 1);
  return end >= 0 ? source.slice(start, end) : source.slice(start);
};
const failures = [];
const check = (ok, message) => {
  if (!ok) failures.push(message);
};

const APP_ID = 'io.mixdog.app';
const config = JSON.parse(read('capacitor.config.json'));
check(config.appId === APP_ID, 'capacitor.config.json appId');

// Android
const gradle = read('android/app/build.gradle');
check(gradle.includes(`namespace "${APP_ID}"`) && gradle.includes(`applicationId "${APP_ID}"`), 'gradle ids');
check(gradle.includes('firebase-messaging'), 'gradle firebase-messaging dependency');
const manifest = read('android/app/src/main/AndroidManifest.xml');
check(
  manifest.includes('.MixdogMessagingService') && manifest.includes('com.google.firebase.MESSAGING_EVENT'),
  'manifest FCM service'
);
check(manifest.includes('android.permission.POST_NOTIFICATIONS'), 'manifest POST_NOTIFICATIONS');
for (const name of [
  'MainActivity',
  'MixdogMessagingService',
  'MixdogNativeHost',
  'MixdogKeys',
  'MixdogViewKeys',
  'NativePushCrypto',
  'MixdogFileSave',
  'FileSaveSessions',
]) {
  check(existsSync(join(root, `android/app/src/main/java/io/mixdog/app/${name}.java`)), `android ${name}.java`);
}
check(existsSync(join(root, 'android/app/src/main/res/drawable/ic_stat_mixdog.xml')), 'android notification icon');
check(
  existsSync(join(root, 'android/app/src/main/java/io/mixdog/app/MixdogAppUpdater.java')),
  'android MixdogAppUpdater.java'
);
check(manifest.includes('android.permission.REQUEST_INSTALL_PACKAGES'), 'manifest REQUEST_INSTALL_PACKAGES');
check(
  read('android/app/src/main/res/xml/file_paths.xml').includes(
    '<external-files-path name="updates" path="updates/" />'
  ),
  'file_paths updates folder'
);

// iOS
const pbx = read('ios/App/App.xcodeproj/project.pbxproj');
check(pbx.includes(`PRODUCT_BUNDLE_IDENTIFIER = ${APP_ID};`), 'pbxproj app bundle id');
check(pbx.includes(`PRODUCT_BUNDLE_IDENTIFIER = ${APP_ID}.NotificationService;`), 'pbxproj extension bundle id');
check(pbx.includes('DEVELOPMENT_TEAM = Q6C35DQU78;'), 'pbxproj team id');
check(
  /MIXDOG_APS_ENVIRONMENT = production;/u.test(pbx) && /MIXDOG_APS_ENVIRONMENT = development;/u.test(pbx),
  'aps environments'
);
const defined = new Set([...pbx.matchAll(/^\t\t([0-9A-F]{24}) /gmu)].map((match) => match[1]));
const used = new Set([...pbx.matchAll(/\b([0-9A-F]{24})\b/gu)].map((match) => match[1]));
for (const id of used) check(defined.has(id), `pbxproj references undefined object ${id}`);
check(pbx.split('{').length === pbx.split('}').length, 'pbxproj braces balance');
for (const file of [
  'App/MixdogNativeBridge.swift',
  'App/MixdogViewController.swift',
  'App/AppDelegate.swift',
  'App/SceneDelegate.swift',
  'Shared/NativePushCrypto.swift',
  'Shared/MixdogKeychain.swift',
  'NotificationService/NotificationService.swift',
  'NotificationService/Info.plist',
  'NotificationService/NotificationService.entitlements',
  'App/App.entitlements',
]) {
  check(existsSync(join(root, 'ios/App', file)), `ios ${file} exists`);
  check(pbx.includes(`path = ${file.split('/').pop()};`), `pbxproj lists ${file}`);
}
check(
  read('ios/App/App/Base.lproj/Main.storyboard').includes('customClass="MixdogViewController"'),
  'storyboard controller'
);
const group = '$(AppIdentifierPrefix)io.mixdog.app.shared';
for (const file of [
  'ios/App/App/Info.plist',
  'ios/App/NotificationService/Info.plist',
  'ios/App/App/App.entitlements',
  'ios/App/NotificationService/NotificationService.entitlements',
]) {
  check(read(file).includes(group), `${file} keychain group`);
}
check(read('ios/App/App/App.entitlements').includes('$(MIXDOG_APS_ENVIRONMENT)'), 'app aps-environment');
check(
  read('ios/App/NotificationService/Info.plist').includes('com.apple.usernotifications.service'),
  'extension point'
);
check(read('ios/App/App/Info.plist').includes('remote-notification'), 'remote-notification background mode');
// An app built with the iOS 27 SDK starts only with a scene manifest, and opened URLs then reach the scene delegate alone.
const infoPlist = read('ios/App/App/Info.plist');
const sceneDelegate = read('ios/App/App/SceneDelegate.swift');
check(
  infoPlist.includes('<key>UIApplicationSceneManifest</key>') &&
    infoPlist.includes('<string>$(PRODUCT_MODULE_NAME).SceneDelegate</string>') &&
    /<key>UISceneStoryboardFile<\/key>\s*<string>Main<\/string>/u.test(infoPlist),
  'scene manifest'
);
check(
  /willConnectTo[\s\S]*loadViewIfNeeded\(\)[\s\S]*connectionOptions\.urlContexts/u.test(sceneDelegate) &&
    sceneDelegate.includes('ApplicationDelegateProxy.shared.application(.shared, open:'),
  'ios opened URLs reach Capacitor on a cold and a warm start'
);
check(
  read('ios/App/Podfile').includes("build_settings.delete('IPHONEOS_DEPLOYMENT_TARGET')"),
  'Podfile keeps every pod at the platform version (Xcode 27 refuses targets below iOS 15)'
);

// Origin allow-list: no wildcard navigation, bridge restricted to allowed origins.
check(!('allowNavigation' in (config.server ?? {})), 'capacitor.config.json must not set server.allowNavigation');
const javaDir = 'android/app/src/main/java/io/mixdog/app/';
const mainActivity = read(`${javaDir}MainActivity.java`);
const nativeHost = read(`${javaDir}MixdogNativeHost.java`);
check(!/addJavascriptInterface/u.test(mainActivity + nativeHost), 'android must not use addJavascriptInterface');
check(
  nativeHost.includes('addWebMessageListener') && nativeHost.includes('OriginPolicy.isAllowed'),
  'android bridge origin checks'
);
check(
  nativeHost.includes('isMainFrame') && nativeHost.includes('OriginPolicy.isBundled(origin)'),
  'android main-frame / bundled-only setAllowedOrigins'
);
check(
  nativeHost.includes('optJSONArray("hostIds")') &&
    read(`${javaDir}MixdogMessagingService.java`).includes(
      'if (!OriginPolicy.showsPushFrom(hostId, MixdogOrigins.hostIds(this))) return;'
    ),
  'android shows no push from a PC removed from the phone'
);
const webViewClientJava = read(`${javaDir}MixdogWebViewClient.java`);
check(
  mainActivity.includes('MixdogWebViewClient') && webViewClientJava.includes('shouldOverrideUrlLoading'),
  'android navigation guard'
);
// A failed relay page is brought back under a cover, not left on the browser's
// error page; the network trigger needs the network-state permission. The cover
// is the app's background alone (#111): no text, no spinner, no button.
check(
  webViewClientJava.includes('onReceivedError') && mainActivity.includes('MixdogReconnect'),
  'android reconnect hooks'
);
const reconnectJava = read(`${javaDir}MixdogReconnect.java`);
check(
  existsSync(join(root, `${javaDir}NetworkSwitchTracker.java`)) &&
    mainActivity.includes('onStop()') &&
    mainActivity.includes('nativeHost.onBackground()') &&
    mainActivity.includes('notifyNetworkChanged()') &&
    nativeHost.includes('"mixdognativebackground"') &&
    nativeHost.includes('"mixdognativeforeground"') &&
    nativeHost.includes('"mixdognativenetwork"') &&
    reconnectJava.includes('registerDefaultNetworkCallback') &&
    reconnectJava.includes('NET_CAPABILITY_VALIDATED') &&
    reconnectJava.includes('activity.notifyNetworkChanged()'),
  'android immediate background suspend and foreground network-switch notifications'
);
check(manifest.includes('android.permission.ACCESS_NETWORK_STATE'), 'manifest ACCESS_NETWORK_STATE');
const lightColors = read('android/app/src/main/res/values/colors.xml');
const darkColors = read('android/app/src/main/res/values-night/colors.xml');
check(
  /<color name="mixdogWebViewSurface">#fcfcfc<\/color>/iu.test(lightColors) &&
    /<color name="mixdogWebViewBand">#f7f7f7<\/color>/iu.test(lightColors) &&
    /<color name="mixdogWebViewSurface">#111111<\/color>/iu.test(darkColors) &&
    /<color name="mixdogWebViewBand">#181818<\/color>/iu.test(darkColors),
  'android light/dark WebView backing colors match renderer themes'
);
check(
  mainActivity.includes('findViewById(com.getcapacitor.android.R.id.webview)') &&
    mainActivity.includes('applyWebViewThemeColors(this, webView)') &&
    mainActivity.includes('webView.setBackgroundColor(surface)') &&
    mainActivity.includes('((View) webView.getParent()).setBackgroundColor(band)') &&
    mainActivity.includes('R.color.mixdogWebViewSurface') &&
    mainActivity.includes('R.color.mixdogWebViewBand') &&
    mainActivity.includes('onConfigurationChanged'),
  'android MainActivity programmatically applies DayNight backing colors to WebView and its parent'
);
check(
  mainActivity.includes('"MixdogNativeTheme"') &&
    mainActivity.includes('addWebMessageListener') &&
    mainActivity.includes('isMainFrame') &&
    mainActivity.includes('OriginPolicy.isAllowed') &&
    mainActivity.includes('explicitWebViewSurfaceColor') &&
    mainActivity.includes('explicitWebViewBandColor') &&
    mainActivity.includes('followSystem'),
  'android WebView synchronizes explicit Mixdog theme backing without overwriting onConfigurationChanged'
);
const androidPickerBody = sliceSection(mainActivity, 'void applyPickerThemeBacking()', '\n  void openHostPicker()');
const androidOpenPickerBody = sliceSection(
  mainActivity,
  'void openHostPicker()',
  '\n  private void applyWebViewThemeColors('
);
check(
  androidPickerBody.includes('ContextCompat.getColor(this, R.color.mixdogBand)') &&
    androidPickerBody.includes('explicitWebViewSurfaceColor = pickerBg;') &&
    androidPickerBody.includes('explicitWebViewBandColor = pickerBg;') &&
    androidPickerBody.includes('applyWebViewThemeColors(this, webView);') &&
    androidOpenPickerBody.includes('applyPickerThemeBacking();') &&
    mainActivity.includes('setAppearanceLightStatusBars') &&
    mainActivity.includes('setAppearanceLightNavigationBars') &&
    reconnectJava.includes('activity.openHostPicker()') &&
    nativeHost.includes('activity.openHostPicker()') &&
    webViewClientJava.includes('OriginPolicy.isBundled(OriginPolicy.originOf(url))') &&
    webViewClientJava.includes('activity.applyPickerThemeBacking()'),
  'android resets dark #181818 picker backing and system bars when returning to the bundled saved-PC picker'
);
const viewController = read('ios/App/App/MixdogViewController.swift');
const applyBackingBody = sliceSection(viewController, 'private func applyBackingColors(', '\n    func ');
const storedSurfaceIdx = applyBackingBody.indexOf('currentSurfaceColor = surface');
const storedBandIdx = applyBackingBody.indexOf('currentBandColor = band');
const applyBandIdx = applyBackingBody.indexOf('applyWindowBandColor()');
const applySurfaceIdx = applyBackingBody.indexOf('webView?.backgroundColor = surface');
check(
  viewController.includes('userInterfaceStyle == .dark') &&
    viewController.includes('0x11') &&
    viewController.includes('0xfc') &&
    viewController.includes('0x18') &&
    viewController.includes('0xf7') &&
    viewController.includes('view.window?.backgroundColor = currentBandColor') &&
    storedSurfaceIdx >= 0 &&
    storedBandIdx >= 0 &&
    applyBandIdx > storedBandIdx &&
    applySurfaceIdx > storedSurfaceIdx &&
    applyBackingBody.includes('view !== webView') &&
    applyBackingBody.includes('webView?.isOpaque = false') &&
    applyBackingBody.includes('webView?.scrollView.backgroundColor = surface') &&
    applyBackingBody.includes('webView?.underPageBackgroundColor = surface') &&
    applyBackingBody.includes('setNeedsStatusBarAppearanceUpdate()') &&
    viewController.includes('override var preferredStatusBarStyle: UIStatusBarStyle') &&
    /override func viewWillAppear\([^)]*\)\s*\{[^}]*applyWindowBandColor\(\)/u.test(viewController) &&
    /override func viewDidAppear\([^)]*\)\s*\{[^}]*applyWindowBandColor\(\)/u.test(viewController),
  'ios WKWebView stores and preserves distinct window band and non-opaque WebView surface backing colors'
);
check(
  viewController.includes('"mixdogTheme"') &&
    viewController.includes('WKScriptMessageHandler') &&
    viewController.includes('frameInfo.isMainFrame') &&
    viewController.includes('MixdogOriginPolicy.isAllowed(origin)') &&
    viewController.includes('applyThemeBacking') &&
    viewController.includes('followSystem'),
  'ios WKWebView synchronizes explicit Mixdog theme backing with origin checks'
);
const swiftBridge = read('ios/App/App/MixdogNativeBridge.swift');
const swiftDidCommitBody = sliceSection(
  swiftBridge,
  'func webView(_ webView: WKWebView, didCommit navigation: WKNavigation!)',
  '\n    func webView('
);
const swiftOpenPickerBody = sliceSection(swiftBridge, 'private func openHostPicker()', '\n    // MARK:');
check(
  viewController.includes('func applyPickerThemeBacking()') &&
    viewController.includes('pickerBandColor') &&
    swiftOpenPickerBody.includes('applyPickerThemeBacking()') &&
    swiftOpenPickerBody.includes('controller.webView?.load') &&
    swiftOpenPickerBody.indexOf('applyPickerThemeBacking()') <
      swiftOpenPickerBody.indexOf('controller.webView?.load') &&
    swiftDidCommitBody.includes('MixdogOriginPolicy.bundled.contains(origin)') &&
    swiftDidCommitBody.includes('applyPickerThemeBacking()'),
  'ios resets dark #181818 picker backing when returning to the bundled saved-PC picker'
);
const offlineCover = read('android/app/src/main/res/layout/mixdog_reconnect.xml');
check(
  offlineCover.includes('android:background="@color/mixdogOfflineFrame"') &&
    !/<(TextView|ProgressBar|Button|ImageView)\b/u.test(offlineCover) &&
    /<color name="mixdogOfflineFrame">#111111<\/color>/u.test(
      read('android/app/src/main/res/values/mixdog_colors.xml')
    ),
  'android offline cover is the app background alone'
);
// Soft keyboard: adjustResize on older releases; under Android 15+ edge-to-edge
// MainActivity fits the WebView to the IME insets itself, as the single owner.
check(manifest.includes('android:windowSoftInputMode="adjustResize"'), 'manifest adjustResize');
check(
  mainActivity.includes('WindowInsetsCompat.Type.ime()') && mainActivity.includes('WebViewInsets.margins'),
  'android WebView fits the soft keyboard'
);
check(
  !('adjustMarginsForEdgeToEdge' in (config.android ?? {})),
  'capacitor.config.json must leave edge-to-edge margins to MainActivity'
);
check(gradle.includes('androidx.webkit:webkit'), 'gradle androidx.webkit dependency');
check(
  swiftBridge.includes('frameInfo.isMainFrame') && swiftBridge.includes('frameInfo.securityOrigin'),
  'ios handler checks calling frame'
);
check(
  swiftBridge.includes('window.location.origin') && swiftBridge.includes('MixdogOriginPolicy.isAllowed(origin)'),
  'ios user script / handler origin checks'
);
check(
  swiftBridge.includes('decidePolicyFor') && viewController.includes('MixdogNavigationDelegate'),
  'ios navigation guard'
);
const swiftService = read('ios/App/NotificationService/NotificationService.swift');
const swiftForgotten = sliceSection(swiftService, '!MixdogKeychain.showsPush(from: hostId)', 'content.title = title');
check(
  swiftBridge.includes('MixdogKeychain.saveHostIds(args?["hostIds"] as? [String])') &&
    swiftForgotten.includes('content.sound = nil') &&
    swiftForgotten.includes('content.userInfo = ["mxHostId": hostId]') &&
    swiftForgotten.includes('return contentHandler(content)') &&
    /MixdogKeychain\.showsPush\(from: hostId\) \? \[\.banner, \.list, \.sound\] : \[\]/u.test(swiftBridge),
  'ios shows no text, sound or action of a push from a PC removed from the phone, and nothing with the app open'
);
const viewKeysJava = read(`${javaDir}MixdogViewKeys.java`);
const swiftKeychain = read('ios/App/Shared/MixdogKeychain.swift');
check(
  viewKeysJava.includes('"AndroidKeyStore"') &&
    nativeHost.includes('MixdogViewKeys.keepOnly(activity, pcs);') &&
    manifest.includes('android:allowBackup="false"') &&
    swiftKeychain.includes('kSecAttrAccessibleWhenUnlockedThisDeviceOnly') &&
    swiftBridge.includes('MixdogKeychain.keepViewKeys(of: pcs)'),
  'the stored view keys live in the system key store and go with a PC removed from the phone'
);
// Each platform names the key by the origin the message came from, never by what the page says of itself.
const javaMessage = sliceSection(nativeHost, 'public void onPostMessage(', 'private static void reply(');
const javaViewKeys = sliceSection(viewKeysJava, 'static void handle(', 'static void keepOnly(');
check(
  /OriginPolicy\.originOf\(sourceOrigin\.toString\(\)\);\s*if \(!isMainFrame \|\| [^;]+\) return;[\s\S]*MixdogViewKeys\.handle\(\s*activity,\s*method,\s*origin,/u.test(
    javaMessage
  ) &&
    javaViewKeys.includes('StoredViewHosts.keyOf(origin, hostId, MixdogOrigins.pcs(app))') &&
    javaViewKeys.indexOf('StoredViewHosts.keyOf(') < javaViewKeys.indexOf('.remove('),
  'android gives and drops a stored view key only for the PC saved with the page’s own origin, main frame only'
);
const swiftMessage = sliceSection(swiftBridge, 'guard message.frameInfo.isMainFrame', 'case "takeLaunchTimes"');
const swiftKeyOf = sliceSection(swiftBridge, 'static func viewKeyName(', 'static func isAllowed(url');
check(
  swiftMessage.includes('MixdogOriginPolicy.origin(of: message.frameInfo.securityOrigin)') &&
    (swiftMessage.match(/MixdogOriginPolicy\.viewKeyName\(origin: origin, hostId: /gu) ?? []).length === 2 &&
    (swiftMessage.match(/MixdogKeychain\.(?:view|dropView)Key\(named: name\)/gu) ?? []).length === 2 &&
    swiftKeyOf.includes('savedPcs.contains(name)'),
  'ios gives and drops a stored view key only for the PC saved with the page’s own origin, main frame only'
);
const policyCases = JSON.parse(read('test-vectors/origin-policy.json'));
check(policyCases.allowed.length > 0 && policyCases.origin.length > 0, 'origin policy cases');

// Shared contract
const vector = JSON.parse(read('test-vectors/native-push-v1.json'));
check(typeof vector.mx === 'string' && typeof vector.devicePrivatePkcs8 === 'string', 'test vector');

if (failures.length) {
  console.error(`[verify:native] ${failures.length} problem(s):\n- ${failures.join('\n- ')}`);
  process.exit(1);
}
console.log('[verify:native] ok');
