package dev.aside.client

/** The Rust core (host/crates/aside-client), built into libaside_client.so. */
object Native {
    init {
        System.loadLibrary("aside_client")
        init()
    }

    private external fun init()

    /** Version of the Rust core. */
    external fun version(): String
}
