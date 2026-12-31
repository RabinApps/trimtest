package a

import java.time.Duration

/** Keeps a value for a while. */
class Cache<K, V>(private val keep: Duration = Duration.ofSeconds(30)) {
    private val items = mutableMapOf<K, V>()

    fun get(key: K, make: (K) -> V): V = items.getOrPut(key) { make(key) }

    val size: Int
        get() = items.size
}

android {
    defaultConfig {
        applicationId = "com.example.app"
        // Set from the build.
        versionCode = 1
        versionName = "1.${'$'}{size}"
    }
    buildTypes { release { isMinifyEnabled = true } }
}
