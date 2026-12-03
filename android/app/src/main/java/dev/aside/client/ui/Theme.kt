package dev.aside.client.ui

import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color

/** Aside green, shared with the PC side (tray, settings window). */
val AsideGreen = Color(0xFF2EA062)

private val Light = lightColorScheme(
    primary = AsideGreen,
    onPrimary = Color.White,
    secondaryContainer = Color(0xFFDDF1E5),
    onSecondaryContainer = Color(0xFF0E4A2A),
    background = Color(0xFFF0F3F6),
    onBackground = Color(0xFF16181A),
    surface = Color.White,
    onSurface = Color(0xFF16181A),
    surfaceContainer = Color(0xFFF7F9FA),
    onSurfaceVariant = Color(0xFF6B7178),
    outlineVariant = Color(0xFFE3E7EB),
)

private val Dark = darkColorScheme(
    primary = Color(0xFF53C98A),
    onPrimary = Color(0xFF00210F),
    secondaryContainer = Color(0xFF1F3B2B),
    onSecondaryContainer = Color(0xFFBDEBD0),
    background = Color(0xFF141618),
    onBackground = Color(0xFFE6E8EA),
    surface = Color(0xFF202326),
    onSurface = Color(0xFFE6E8EA),
    surfaceContainer = Color(0xFF1A1D1F),
    onSurfaceVariant = Color(0xFF9AA1A8),
    outlineVariant = Color(0xFF2E3236),
)

@Composable
fun AsideTheme(content: @Composable () -> Unit) {
    MaterialTheme(colorScheme = if (isSystemInDarkTheme()) Dark else Light, content = content)
}
