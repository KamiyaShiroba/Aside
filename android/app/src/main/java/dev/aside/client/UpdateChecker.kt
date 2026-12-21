package dev.aside.client

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.util.Log
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.json.JSONObject
import java.net.HttpURLConnection
import java.net.URL

data class UpdateInfo(
    val version: String,
    val pageUrl: String,
    val notes: String,
)

sealed interface UpdateCheckResult {
    data class Available(val info: UpdateInfo) : UpdateCheckResult
    data object UpToDate : UpdateCheckResult
    data object Error : UpdateCheckResult
}

/**
 * Checks GitHub Releases for a newer Aside release (design §12.3).
 *
 * Play-Store friendly: never downloads or installs APKs itself; only shows release notes and
 * opens the GitHub Releases page in the system browser when the user taps "Open download page".
 */
object UpdateChecker {
    private const val TAG = "AsideUpdate"
    private const val API_URL = "https://api.github.com/repos/KamiyaShiroba/Aside/releases/latest"
    const val RELEASES_PAGE_URL = "https://github.com/KamiyaShiroba/Aside/releases/latest"
    private const val ALLOWED_PREFIX = "https://github.com/KamiyaShiroba/Aside/"
    private const val PREFS = "update_check"
    private const val CHECK_INTERVAL_MS = 24L * 60 * 60 * 1000
    private const val MAX_NOTES_CHARS = 800

    fun currentVersion(context: Context): String =
        runCatching { context.packageManager.getPackageInfo(context.packageName, 0).versionName }
            .getOrNull()
            .orEmpty()

    /** Checks at most once every 24 hours; returns cached update info if still newer. */
    suspend fun checkIfDue(context: Context): UpdateInfo? = withContext(Dispatchers.IO) {
        val prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        val now = System.currentTimeMillis()
        val last = prefs.getLong("checked_ms", 0L)
        val current = currentVersion(context)
        if (last > 0L && now - last < CHECK_INTERVAL_MS) {
            return@withContext cachedUpdate(prefs, current)
        }
        when (val r = checkNow(context)) {
            is UpdateCheckResult.Available -> r.info
            else -> cachedUpdate(prefs, current)
        }
    }

    /** Runs an immediate check against GitHub Releases. */
    suspend fun checkNow(context: Context): UpdateCheckResult = withContext(Dispatchers.IO) {
        val prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        val current = currentVersion(context)
        val etag = prefs.getString("etag", null)
        try {
            val conn = (URL(API_URL).openConnection() as HttpURLConnection).apply {
                requestMethod = "GET"
                connectTimeout = 10_000
                readTimeout = 15_000
                setRequestProperty("Accept", "application/vnd.github+json")
                setRequestProperty("X-GitHub-Api-Version", "2022-11-28")
                setRequestProperty("User-Agent", "Aside-Android/$current")
                if (!etag.isNullOrEmpty()) setRequestProperty("If-None-Match", etag)
            }
            try {
                val code = conn.responseCode
                val now = System.currentTimeMillis()
                when (code) {
                    HttpURLConnection.HTTP_NOT_MODIFIED -> {
                        prefs.edit().putLong("checked_ms", now).apply()
                        val cached = cachedUpdate(prefs, current)
                        if (cached != null) UpdateCheckResult.Available(cached) else UpdateCheckResult.UpToDate
                    }
                    HttpURLConnection.HTTP_NOT_FOUND -> {
                        // Repo has no published releases yet.
                        clearCache(prefs, now)
                        UpdateCheckResult.UpToDate
                    }
                    HttpURLConnection.HTTP_OK -> {
                        val body = conn.inputStream.bufferedReader().use { it.readText() }
                        val newEtag = conn.getHeaderField("ETag")
                        val info = parseRelease(body, current)
                        prefs.edit().apply {
                            putLong("checked_ms", now)
                            if (!newEtag.isNullOrEmpty()) putString("etag", newEtag)
                            if (info != null) {
                                putString("version", info.version)
                                putString("url", info.pageUrl)
                                putString("notes", info.notes)
                            } else {
                                remove("version")
                                remove("url")
                                remove("notes")
                            }
                        }.apply()
                        if (info != null) UpdateCheckResult.Available(info) else UpdateCheckResult.UpToDate
                    }
                    HttpURLConnection.HTTP_FORBIDDEN, 429 -> {
                        Log.i(TAG, "GitHub API returned HTTP $code; falling back to web releases/latest")
                        return@withContext checkWebFallback(prefs, current)
                    }
                    else -> {
                        Log.w(TAG, "update check HTTP $code")
                        UpdateCheckResult.Error
                    }
                }
            } finally {
                conn.disconnect()
            }
        } catch (e: Exception) {
            Log.w(TAG, "update check failed: ${e.message}")
            UpdateCheckResult.Error
        }
    }

    private fun checkWebFallback(prefs: android.content.SharedPreferences, current: String): UpdateCheckResult {
        return try {
            val conn = (URL(RELEASES_PAGE_URL).openConnection() as HttpURLConnection).apply {
                requestMethod = "GET"
                instanceFollowRedirects = true
                connectTimeout = 10_000
                readTimeout = 15_000
                setRequestProperty("Accept", "application/json")
                setRequestProperty("User-Agent", "Aside-Android/$current")
            }
            try {
                val code = conn.responseCode
                val now = System.currentTimeMillis()
                when (code) {
                    HttpURLConnection.HTTP_NOT_FOUND -> {
                        clearCache(prefs, now)
                        UpdateCheckResult.UpToDate
                    }
                    HttpURLConnection.HTTP_OK -> {
                        val body = conn.inputStream.bufferedReader().use { it.readText() }
                        val info = parseRelease(body, current)
                        prefs.edit().apply {
                            putLong("checked_ms", now)
                            if (info != null) {
                                putString("version", info.version)
                                putString("url", info.pageUrl)
                                putString("notes", info.notes)
                            } else {
                                remove("version")
                                remove("url")
                                remove("notes")
                            }
                        }.apply()
                        if (info != null) UpdateCheckResult.Available(info) else UpdateCheckResult.UpToDate
                    }
                    else -> {
                        Log.w(TAG, "web fallback update check HTTP $code")
                        UpdateCheckResult.Error
                    }
                }
            } finally {
                conn.disconnect()
            }
        } catch (e: Exception) {
            Log.w(TAG, "web fallback update check failed: ${e.message}")
            UpdateCheckResult.Error
        }
    }

    fun openReleasePage(context: Context, url: String? = null) {
        val target = if (url != null && isAllowedUrl(url)) url else RELEASES_PAGE_URL
        runCatching {
            val intent = Intent(Intent.ACTION_VIEW, Uri.parse(target)).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            context.startActivity(intent)
        }
    }

    private fun isAllowedUrl(url: String): Boolean =
        url.startsWith(ALLOWED_PREFIX) || url == "https://github.com/KamiyaShiroba/Aside/releases"

    private fun cachedUpdate(prefs: android.content.SharedPreferences, current: String): UpdateInfo? {
        val v = prefs.getString("version", null) ?: return null
        if (!isNewer(current, v)) return null
        val url = prefs.getString("url", null)?.takeIf { isAllowedUrl(it) } ?: RELEASES_PAGE_URL
        val notes = prefs.getString("notes", "").orEmpty()
        return UpdateInfo(v, url, notes)
    }

    private fun clearCache(prefs: android.content.SharedPreferences, now: Long) {
        prefs.edit()
            .putLong("checked_ms", now)
            .remove("version")
            .remove("url")
            .remove("notes")
            .apply()
    }

    internal fun parseRelease(jsonText: String, currentVersion: String): UpdateInfo? {
        val obj = JSONObject(jsonText)
        if (obj.optBoolean("draft", false) || obj.optBoolean("prerelease", false)) return null
        val rawTag = obj.optString("tag_name", "").trim()
        val version = rawTag.removePrefix("v").removePrefix("V")
        if (version.isEmpty() || !isNewer(currentVersion, version)) return null
        val htmlUrl = obj.optString("html_url", "").ifEmpty {
            obj.optString("update_url", "")
                .takeIf { it.startsWith("/KamiyaShiroba/Aside/releases/tag/") }
                ?.let { "https://github.com$it" }
                .orEmpty()
        }.takeIf { isAllowedUrl(it) } ?: RELEASES_PAGE_URL
        val rawNotes = obj.optString("body", "").replace("\r\n", "\n").trim()
        val notes = if (rawNotes.length <= MAX_NOTES_CHARS) rawNotes else rawNotes.take(MAX_NOTES_CHARS) + "…"
        return UpdateInfo(version = version, pageUrl = htmlUrl, notes = notes)
    }

    internal fun parseSemver(raw: String): Triple<LongArray, Boolean, Boolean>? {
        val clean = raw.trim().removePrefix("v").removePrefix("V").substringBefore('+')
        val dash = clean.indexOf('-')
        val core = if (dash >= 0) clean.substring(0, dash) else clean
        val pre = dash >= 0 && dash + 1 < clean.length
        val parts = core.split('.')
        if (parts.size < 2 || parts.size > 3) return null
        val major = parts[0].toLongOrNull() ?: return null
        val minor = parts[1].toLongOrNull() ?: return null
        val patch = if (parts.size == 3) parts[2].toLongOrNull() ?: return null else 0L
        return Triple(longArrayOf(major, minor, patch), pre, true)
    }

    internal fun isNewer(current: String, candidate: String): Boolean {
        val c = parseSemver(current) ?: return false
        val l = parseSemver(candidate) ?: return false
        for (i in 0..2) {
            if (l.first[i] != c.first[i]) return l.first[i] > c.first[i]
        }
        return c.second && !l.second
    }
}
