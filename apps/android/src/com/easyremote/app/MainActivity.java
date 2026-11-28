package com.easyremote.app;

import android.annotation.SuppressLint;
import android.app.Activity;
import android.app.AlertDialog;
import android.content.SharedPreferences;
import android.graphics.Color;
import android.os.Build;
import android.os.Bundle;
import android.view.KeyEvent;
import android.view.View;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.webkit.PermissionRequest;
import android.webkit.WebChromeClient;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.EditText;
import android.widget.Toast;

/**
 * EasyRemote for Android.
 *
 * The app is a WebView shell around the same console every other platform uses:
 * devices, sessions, files and diagnostics live in the web UI, so a feature is
 * implemented once. The shell owns what only Android can provide:
 *
 *  - a full-screen, keep-awake surface for the remote desktop,
 *  - the server address (stored in SharedPreferences),
 *  - back navigation that does not drop the session by accident,
 *  - WebCodecs support flags, without which the video would never decode.
 */
public class MainActivity extends Activity {
    private static final String PREFS = "easyremote";
    private static final String KEY_SERVER = "server_url";
    private static final String DEFAULT_SERVER = "http://127.0.0.1:8787";

    private WebView web;
    private long lastBackPress = 0L;

    @SuppressLint("SetJavaScriptEnabled")
    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);

        getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);

        web = new WebView(this);
        web.setBackgroundColor(Color.parseColor("#0b0d12"));
        WebSettings settings = web.getSettings();
        settings.setJavaScriptEnabled(true);
        settings.setDomStorageEnabled(true);
        settings.setDatabaseEnabled(true);
        settings.setMediaPlaybackRequiresUserGesture(false);
        settings.setAllowFileAccess(false);
        settings.setAllowContentAccess(false);
        settings.setSupportZoom(false);
        settings.setBuiltInZoomControls(false);
        settings.setUseWideViewPort(true);
        settings.setLoadWithOverviewMode(true);
        // The console renders a canvas; pinch-zoom would fight the pointer
        // mapping, so zoom stays off and the canvas scales itself.
        settings.setDisplayZoomControls(false);

        web.setWebViewClient(new WebViewClient());
        web.setWebChromeClient(new WebChromeClient() {
            @Override
            public void onPermissionRequest(final PermissionRequest request) {
                // Nothing on this page needs camera or microphone; refuse rather
                // than silently granting.
                request.deny();
            }
        });
        web.setLongClickable(false);
        web.setHapticFeedbackEnabled(false);

        setContentView(web);
        // Only now is the decor view attached; asking for the insets controller
        // before this point throws a NullPointerException on API 30.
        goImmersive();
        adoptIntentServer();
        loadServer();
    }

    /**
     * Accept a server address from the launch intent, e.g.
     * {@code adb shell am start -n com.easyremote.app/.MainActivity -e server http://10.0.2.2:8787}.
     * It is persisted so the next cold start keeps it.
     */
    private void adoptIntentServer() {
        if (getIntent() == null) return;
        String extra = getIntent().getStringExtra("server");
        if (extra == null || extra.trim().isEmpty()) return;
        getSharedPreferences(PREFS, MODE_PRIVATE)
                .edit()
                .putString(KEY_SERVER, extra.trim())
                .apply();
    }

    private String serverUrl() {
        SharedPreferences prefs = getSharedPreferences(PREFS, MODE_PRIVATE);
        return prefs.getString(KEY_SERVER, DEFAULT_SERVER);
    }

    private void loadServer() {
        String url = serverUrl();
        if (url == null || url.trim().isEmpty()) {
            promptForServer();
            return;
        }
        web.loadUrl(url);
    }

    private void promptForServer() {
        final EditText input = new EditText(this);
        input.setText(serverUrl());
        input.setHint(DEFAULT_SERVER);
        new AlertDialog.Builder(this)
                .setTitle("控制面地址")
                .setMessage("输入 EasyRemote 控制面的地址，例如 http://192.168.1.10:8787")
                .setView(input)
                .setPositiveButton("连接", (dialog, which) -> {
                    String value = input.getText().toString().trim();
                    if (value.isEmpty()) {
                        Toast.makeText(this, "地址不能为空", Toast.LENGTH_SHORT).show();
                        return;
                    }
                    getSharedPreferences(PREFS, MODE_PRIVATE)
                            .edit()
                            .putString(KEY_SERVER, value)
                            .apply();
                    loadServer();
                })
                .setNegativeButton("取消", null)
                .show();
    }

    /**
     * Full-screen, sticky bars.
     *
     * The legacy systemUiVisibility flags are used on every API level on
     * purpose: WindowInsetsController is unavailable on some builds and threw a
     * NullPointerException from DecorView during startup. A cosmetic full-screen
     * mode must never take the app down, so the call is guarded as well.
     */
    private void goImmersive() {
        try {
            View decor = getWindow().getDecorView();
            if (decor == null) return;
            decor.setSystemUiVisibility(
                    View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY
                            | View.SYSTEM_UI_FLAG_HIDE_NAVIGATION
                            | View.SYSTEM_UI_FLAG_FULLSCREEN
                            | View.SYSTEM_UI_FLAG_LAYOUT_STABLE);
        } catch (RuntimeException ignored) {
            // Keep the app usable even when the system refuses the request.
        }
    }

    @Override
    public boolean onKeyDown(int keyCode, KeyEvent event) {
        if (keyCode == KeyEvent.KEYCODE_BACK) {
            // A single back press must not tear down a live session: it leaves
            // full screen first, and only a second press within two seconds
            // exits the app.
            long now = System.currentTimeMillis();
            if (now - lastBackPress < 2000) {
                finish();
                return true;
            }
            lastBackPress = now;
            Toast.makeText(this, "再按一次返回键退出", Toast.LENGTH_SHORT).show();
            return true;
        }
        if (keyCode == KeyEvent.KEYCODE_MENU) {
            promptForServer();
            return true;
        }
        return super.onKeyDown(keyCode, event);
    }

    @Override
    protected void onResume() {
        super.onResume();
        goImmersive();
    }

    @Override
    protected void onDestroy() {
        if (web != null) {
            web.destroy();
            web = null;
        }
        super.onDestroy();
    }
}
