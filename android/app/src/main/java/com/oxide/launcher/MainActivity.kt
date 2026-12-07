package com.oxide.launcher

import android.app.Activity
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.view.ViewGroup
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ProgressBar
import android.widget.ScrollView
import android.widget.TextView
import org.json.JSONArray
import java.io.File

class MainActivity : Activity() {
    private val ui = Handler(Looper.getMainLooper())
    private lateinit var status: TextView
    private lateinit var bar: ProgressBar
    private lateinit var button: Button
    @Volatile private var running = false

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val pad = (16 * resources.displayMetrics.density).toInt()
        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(pad, pad, pad, pad)
        }
        val title = TextView(this).apply { text = "Minilauncher"; textSize = 26f }
        val version = EditText(this).apply { hint = "Version (1.20.1 or latest)"; setText("1.20.1"); setSingleLine() }
        val user = EditText(this).apply { hint = "Username"; setText("Player"); setSingleLine() }
        bar = ProgressBar(this, null, android.R.attr.progressBarStyleHorizontal).apply { max = 100 }
        status = TextView(this).apply { text = "Ready." }
        button = Button(this).apply { text = "Download / Prepare" }
        button.setOnClickListener { start(version.text.toString().trim(), user.text.toString().trim()) }

        val lp = { LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT) }
        listOf(title, version, user, button, bar, status).forEach { root.addView(it, lp()) }
        setContentView(ScrollView(this).apply { addView(root) })
    }

    private fun start(versionIn: String, userIn: String) {
        if (running) return
        running = true
        button.isEnabled = false
        bar.progress = 0
        status.text = "Starting…"
        val version = versionIn.ifEmpty { "latest" }
        val user = userIn.ifEmpty { "Player" }
        val dir = File(getExternalFilesDir(null) ?: filesDir, "minecraft").absolutePath

        val poll = object : Runnable {
            override fun run() {
                if (!running) return
                val p = Native.progress()
                val done = p[0]; val total = p[1]
                bar.progress = if (total > 0) (done * 100 / total).toInt() else 0
                status.text = "Downloading $done / $total files"
                ui.postDelayed(this, 200)
            }
        }
        ui.post(poll)

        Thread {
            val id = Native.install(dir, version, 64)
            running = false
            val msg = if (id.startsWith("ERR:")) {
                id
            } else {
                val cmd = Native.buildLaunch(dir, id, user, "java", 2048)
                if (cmd.startsWith("ERR:")) cmd
                else "Installed $id ✓\nLaunch command built (${JSONArray(cmd).length()} arguments).\n\n" +
                    "Java runtime + OpenGL layer are not bundled yet, so the game can't start from this build."
            }
            ui.post {
                bar.progress = if (msg.startsWith("ERR:")) bar.progress else 100
                status.text = msg
                button.isEnabled = true
            }
        }.start()
    }
}
