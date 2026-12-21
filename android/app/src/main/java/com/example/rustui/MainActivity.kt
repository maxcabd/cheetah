package com.example.rustui

import android.app.Activity
import android.content.Intent
import android.graphics.Color
import android.os.Build
import android.os.Bundle
import android.view.WindowManager
import android.widget.FrameLayout

class MainActivity : Activity() {
    private lateinit var host: RustHost

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        val edgeToEdge = Build.VERSION.SDK_INT >= Build.VERSION_CODES.R
        if (edgeToEdge) {
            window.setDecorFitsSystemWindows(false)
            window.setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_NOTHING)
            window.statusBarColor = Color.TRANSPARENT
            window.navigationBarColor = Color.TRANSPARENT
        }

        val root = FrameLayout(this).apply {
            setBackgroundColor(Color.parseColor("#313338"))
            fitsSystemWindows = !edgeToEdge
        }
        setContentView(root)

        // A deep link launched the app: `linking.initialUrl` reports it.
        if (!DevRuntimeLinks.isDevLink(intent)) {
            LinkInbox.initialUri = intent.data
        }
        NotificationBus.handleOpen(intent)

        host = RustHost(
            this,
            root,
            edgeToEdge,
            // The app named at launch (`--es app NAME`), else the one this
            // build opens (cheetah.toml's, through `cheetah prebuild`).
            intent.getStringExtra("app") ?: BuildConfig.DEFAULT_APP,
            DevRuntimeLinks.serverFor(this, intent),
        )
        root.setOnApplyWindowInsetsListener { _, insets ->
            if (edgeToEdge) {
                host.onWindowInsets(insets)
            }
            insets
        }
        root.requestApplyInsets()

        root.post { host.start() }
    }

    /** A `cheetah://dev` link while running: restart on the new dev server. */
    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        if (DevRuntimeLinks.isDevLink(intent)) {
            setIntent(intent)
            recreate()
        } else if (NotificationBus.handleOpen(intent)) {
            return
        } else if (::host.isInitialized) {
            intent.data?.let { host.onLink(it) }
        }
    }

    @Deprecated("Deprecated in Android")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        @Suppress("DEPRECATION")
        super.onActivityResult(requestCode, resultCode, data)
        if (::host.isInitialized) {
            host.onActivityResult(requestCode, resultCode, data)
        }
    }

    override fun onRequestPermissionsResult(
        requestCode: Int,
        permissions: Array<out String>,
        grantResults: IntArray,
    ) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        if (::host.isInitialized) {
            host.onRequestPermissionsResult(requestCode, grantResults)
        }
    }

    // Without android:enableOnBackInvokedCallback this is still delivered on
    // API 33+, which keeps one code path down to minSdk 24.
    @Deprecated("Deprecated in Android")
    override fun onBackPressed() {
        if (::host.isInitialized && host.onBackPressed()) return
        @Suppress("DEPRECATION")
        super.onBackPressed()
    }

    override fun onStart() {
        super.onStart()
        if (::host.isInitialized) {
            host.setActive(true)
        }
    }

    override fun onStop() {
        if (::host.isInitialized) {
            host.setActive(false)
        }
        super.onStop()
    }

    override fun onDestroy() {
        host.dispose()
        super.onDestroy()
    }
}
