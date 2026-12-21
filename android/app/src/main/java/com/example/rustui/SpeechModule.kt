package com.example.rustui

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Bundle
import android.speech.RecognitionListener
import android.speech.RecognizerIntent
import android.speech.SpeechRecognizer
import org.json.JSONObject

/**
 * `speech` module: speech to text, for voice search and dictation.
 *
 * Calls: `start` {locale?} (asks for the microphone the first time),
 * `stop` (the words so far become the result), `cancel` (no result).
 *
 * Events: `started`; `partial` {text} as words are recognised; `level`
 * {level} 0 to 1, about ten times a second; `final` {text} after a pause
 * in speaking or `stop` (empty when nothing was heard); `error` {error}:
 * `permission_denied`, `unavailable`, or another reason.
 *
 * cheetah.toml's `speech` permission declares RECORD_AUDIO. Recognition is
 * the phone's own recognition service.
 */
class SpeechModule(private val context: ModuleContext) : CheetahApiModule {
    private companion object {
        const val PERMISSION_REQUEST = 0x5EEC
        /** A pause this long after some words ends the phrase (a hint). */
        const val PAUSE_MS = 1400
    }

    private val app = context.context.applicationContext
    private var recognizer: SpeechRecognizer? = null
    private var pendingLocale: String? = null
    private var listening = false
    private var text = ""
    private var lastLevel = 0L

    override fun invoke(method: String, args: JSONObject): Boolean = when (method) {
        "start" -> {
            start(args.optString("locale").ifEmpty { null })
            true
        }
        // The recognizer then sends what it heard (onResults).
        "stop" -> {
            recognizer?.stopListening()
            true
        }
        "cancel" -> {
            teardown()
            true
        }
        else -> false
    }

    override fun dispose() = teardown()

    private fun start(locale: String?) {
        teardown()
        if (!SpeechRecognizer.isRecognitionAvailable(app)) {
            fail("unavailable")
            return
        }
        if (app.checkSelfPermission(Manifest.permission.RECORD_AUDIO) != PackageManager.PERMISSION_GRANTED) {
            val activity = context.activity ?: return fail("unavailable")
            pendingLocale = locale
            activity.requestPermissions(arrayOf(Manifest.permission.RECORD_AUDIO), PERMISSION_REQUEST)
            return
        }
        listen(locale)
    }

    override fun onRequestPermissionsResult(requestCode: Int, grantResults: IntArray): Boolean {
        if (requestCode != PERMISSION_REQUEST) return false
        if (grantResults.firstOrNull() == PackageManager.PERMISSION_GRANTED) {
            listen(pendingLocale)
        } else {
            fail("permission_denied")
        }
        return true
    }

    private fun listen(locale: String?) {
        val recognizer = SpeechRecognizer.createSpeechRecognizer(app)
        this.recognizer = recognizer
        text = ""
        listening = true
        recognizer.setRecognitionListener(object : RecognitionListener {
            override fun onReadyForSpeech(params: Bundle?) {
                context.emit("speech", "started")
            }

            override fun onRmsChanged(rmsdB: Float) {
                val now = System.currentTimeMillis()
                if (now - lastLevel < 100) return
                lastLevel = now
                // About -2 dB (silence) to 10 dB (speaking) as 0 to 1.
                val level = ((rmsdB + 2f) / 12f).coerceIn(0f, 1f)
                context.emit("speech", "level", JSONObject().put("level", level.toDouble()))
            }

            override fun onPartialResults(partialResults: Bundle?) {
                val heard = first(partialResults) ?: return
                if (heard != text) {
                    text = heard
                    context.emit("speech", "partial", JSONObject().put("text", heard))
                }
            }

            override fun onResults(results: Bundle?) {
                first(results)?.let { text = it }
                finish()
            }

            override fun onError(error: Int) {
                when (error) {
                    SpeechRecognizer.ERROR_INSUFFICIENT_PERMISSIONS -> fail("permission_denied")
                    // Ended without (more) words: what was heard is the result.
                    SpeechRecognizer.ERROR_NO_MATCH, SpeechRecognizer.ERROR_SPEECH_TIMEOUT -> finish()
                    else -> if (text.isNotBlank()) finish() else fail("error_$error")
                }
            }

            override fun onBeginningOfSpeech() = Unit
            override fun onBufferReceived(buffer: ByteArray?) = Unit
            override fun onEndOfSpeech() = Unit
            override fun onEvent(eventType: Int, params: Bundle?) = Unit
        })
        val intent = Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH)
            .putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL, RecognizerIntent.LANGUAGE_MODEL_WEB_SEARCH)
            .putExtra(RecognizerIntent.EXTRA_PARTIAL_RESULTS, true)
            .putExtra(RecognizerIntent.EXTRA_MAX_RESULTS, 1)
            .putExtra(RecognizerIntent.EXTRA_SPEECH_INPUT_COMPLETE_SILENCE_LENGTH_MILLIS, PAUSE_MS)
        locale?.let { intent.putExtra(RecognizerIntent.EXTRA_LANGUAGE, it) }
        recognizer.startListening(intent)
    }

    private fun first(bundle: Bundle?): String? =
        bundle?.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION)?.firstOrNull()?.takeIf { it.isNotBlank() }

    private fun finish() {
        if (!listening) return
        val heard = text.trim()
        teardown()
        context.emit("speech", "final", JSONObject().put("text", heard))
    }

    private fun fail(error: String) {
        teardown()
        context.emit("speech", "error", JSONObject().put("error", error))
    }

    private fun teardown() {
        listening = false
        recognizer?.destroy()
        recognizer = null
    }
}
