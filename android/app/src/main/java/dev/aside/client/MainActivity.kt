package dev.aside.client

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import dev.aside.client.ui.AsideApp
import dev.aside.client.ui.AsideTheme

class MainActivity : ComponentActivity() {
    /** Keys go to the PC while a stream is open, whichever view has focus. */
    override fun dispatchKeyEvent(event: android.view.KeyEvent): Boolean =
        StreamInput.active?.handleKey(event) == true || super.dispatchKeyEvent(event)

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        setContent {
            AsideTheme {
                AsideApp()
            }
        }
    }
}
