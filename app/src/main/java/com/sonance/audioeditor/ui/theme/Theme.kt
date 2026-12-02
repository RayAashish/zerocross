package com.sonance.audioeditor.ui.theme

import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.sp

object StudioColors {
    val CanvasOled = Color(0xFF0A0B0E)
    val SurfaceElevated = Color(0xFF12151C)
    val SurfaceCard = Color(0xFF181C26)
    val SurfaceBorder = Color(0xFF262C3B)

    val CyanAccent = Color(0xFF00E5FF)
    val CyanMuted = Color(0xFF007A8C)
    val AmberAccent = Color(0xFFFFB300)
    val CrimsonCut = Color(0xFFFF3D5A)
    val CrimsonOverlay = Color(0x47FF3D5A)
    val AmberOverlay = Color(0x42FFB300)
    val EmeraldKeep = Color(0xFF00E676)
    val IndigoAi = Color(0xFF7C4DFF)

    val TextPrimary = Color(0xFFEBF0F7)
    val TextSecondary = Color(0xFF8C96AA)
    val TextMuted = Color(0xFF566075)

    val MeterGreen = Color(0xFF00E676)
    val MeterYellow = Color(0xFFFFD600)
    val MeterRed = Color(0xFFFF1744)
}

private val StudioDarkColorScheme = darkColorScheme(
    primary = StudioColors.CyanAccent,
    onPrimary = StudioColors.CanvasOled,
    primaryContainer = Color(0xFF003640),
    onPrimaryContainer = StudioColors.CyanAccent,
    secondary = StudioColors.AmberAccent,
    onSecondary = StudioColors.CanvasOled,
    secondaryContainer = Color(0xFF3D2A00),
    onSecondaryContainer = StudioColors.AmberAccent,
    tertiary = StudioColors.IndigoAi,
    onTertiary = Color.White,
    background = StudioColors.CanvasOled,
    onBackground = StudioColors.TextPrimary,
    surface = StudioColors.SurfaceElevated,
    onSurface = StudioColors.TextPrimary,
    surfaceVariant = StudioColors.SurfaceCard,
    onSurfaceVariant = StudioColors.TextSecondary,
    outline = StudioColors.SurfaceBorder,
    error = StudioColors.CrimsonCut,
    onError = Color.White
)

val StudioTypography = Typography(
    titleLarge = TextStyle(
        fontSize = 18.sp,
        fontWeight = FontWeight.SemiBold,
        letterSpacing = (-0.2).sp,
        color = StudioColors.TextPrimary
    ),
    titleMedium = TextStyle(
        fontSize = 15.sp,
        fontWeight = FontWeight.SemiBold,
        color = StudioColors.TextPrimary
    ),
    bodyMedium = TextStyle(
        fontSize = 13.sp,
        fontWeight = FontWeight.Normal,
        color = StudioColors.TextPrimary
    ),
    labelMedium = TextStyle(
        fontSize = 11.sp,
        fontWeight = FontWeight.Medium,
        letterSpacing = 0.4.sp,
        color = StudioColors.TextSecondary
    ),
    labelSmall = TextStyle(
        fontSize = 10.sp,
        fontWeight = FontWeight.Medium,
        fontFamily = FontFamily.Monospace,
        color = StudioColors.TextSecondary
    )
)

@Composable
fun SonanceStudioTheme(content: @Composable () -> Unit) {
    MaterialTheme(
        colorScheme = StudioDarkColorScheme,
        typography = StudioTypography,
        content = content
    )
}
