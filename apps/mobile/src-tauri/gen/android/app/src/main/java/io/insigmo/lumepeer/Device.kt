package io.insigmo.lumepeer

import android.Manifest
import android.app.Activity
import android.app.Activity.RESULT_OK
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.media.projection.MediaProjectionConfig
import android.media.projection.MediaProjectionManager
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.provider.MediaStore.Downloads
import android.provider.MediaStore.MediaColumns
import android.provider.Settings
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import android.view.WindowManager
import android.webkit.MimeTypeMap
import androidx.activity.result.ActivityResult
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import app.tauri.PermissionState
import app.tauri.annotation.ActivityCallback
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.Permission
import app.tauri.annotation.PermissionCallback
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import java.io.File
import java.io.IOException
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import kotlin.concurrent.thread

@InvokeArg
class SwitchArgs {
  var on: Boolean = false
}

@InvokeArg
class IdentityArgs {
  lateinit var name: String
  var key: String? = null
}

@InvokeArg
class ShareArgs {
  lateinit var texts: Map<String, String>
}

@InvokeArg
class LinkArgs {
  lateinit var link: String
}

@InvokeArg
class KeepArgs {
  lateinit var path: String
  lateinit var name: String
}

/** The Android half of `device.rs`. */
@TauriPlugin(
  permissions = [
    Permission(strings = [Manifest.permission.ACCESS_LOCAL_NETWORK], alias = Device.LOCAL_NETWORK),
    Permission(strings = [Manifest.permission.POST_NOTIFICATIONS], alias = Device.NOTIFICATIONS),
  ],
)
class Device(private val activity: Activity) : Plugin(activity) {
  /**
   * Asks whether computers on this network may be reached. Android 17 throws
   * the packets away without a word until the person says yes; before it there
   * is nothing to ask.
   */
  @Command
  fun localNetwork(invoke: Invoke) {
    if (Build.VERSION.SDK_INT < LOCAL_NETWORK_SINCE ||
      getPermissionState(LOCAL_NETWORK) == PermissionState.GRANTED
    ) {
      invoke.resolve(JSObject().apply { put("allowed", true) })
    } else {
      requestPermissionForAlias(LOCAL_NETWORK, invoke, "localNetworkAnswered")
    }
  }

  @PermissionCallback
  fun localNetworkAnswered(invoke: Invoke) {
    val allowed = getPermissionState(LOCAL_NETWORK) == PermissionState.GRANTED
    invoke.resolve(JSObject().apply { put("allowed", allowed) })
  }

  // --- this phone's screen for somebody else (ADR 0212) ---------------------

  /**
   * Asks for the screen and shows it. Notifications first: with another
   * application in front, a guest can be answered nowhere else.
   */
  @Command
  fun share(invoke: Invoke) {
    ScreenService.texts = invoke.parseArgs(ShareArgs::class.java).texts
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU ||
      getPermissionState(NOTIFICATIONS) == PermissionState.GRANTED
    ) {
      askForScreen(invoke)
    } else {
      requestPermissionForAlias(NOTIFICATIONS, invoke, "notificationsAnswered")
    }
  }

  /** A no leaves the page to answer guests in. */
  @PermissionCallback
  fun notificationsAnswered(invoke: Invoke) = askForScreen(invoke)

  private fun askForScreen(invoke: Invoke) {
    val screens = activity.getSystemService(MediaProjectionManager::class.java)
    // All of it, and not one application: a guest's finger goes anywhere.
    val question = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
      screens.createScreenCaptureIntent(MediaProjectionConfig.createConfigForDefaultDisplay())
    } else {
      screens.createScreenCaptureIntent()
    }
    startActivityForResult(invoke, question, "screenAnswered")
  }

  @ActivityCallback
  fun screenAnswered(invoke: Invoke, result: ActivityResult) {
    val yes = result.data
    if (result.resultCode != RESULT_OK || yes == null) {
      invoke.resolve(JSObject().apply { put("allowed", false) })
      return
    }
    ScreenService.asked = { shown ->
      invoke.resolve(JSObject().apply { put("allowed", shown) })
    }
    activity.startForegroundService(
      Intent(activity, ScreenService::class.java)
        .setAction(ScreenService.SHOW)
        .putExtra(ScreenService.CONSENT, yes),
    )
  }

  @Command
  fun stopSharing(invoke: Invoke) {
    ScreenService.stop(activity)
    invoke.resolve()
  }

  @Command
  fun openTouchSettings(invoke: Invoke) {
    activity.startActivity(Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS))
    invoke.resolve()
  }

  /** Where Android 13 and later hide "Allow restricted settings". */
  @Command
  fun openAppSettings(invoke: Invoke) {
    activity.startActivity(
      Intent(
        Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
        Uri.fromParts("package", activity.packageName, null),
      ),
    )
    invoke.resolve()
  }

  @Command
  fun sendLink(invoke: Invoke) {
    val send = Intent(Intent.ACTION_SEND)
      .setType("text/plain")
      .putExtra(Intent.EXTRA_TEXT, invoke.parseArgs(LinkArgs::class.java).link)
    activity.startActivity(Intent.createChooser(send, null))
    invoke.resolve()
  }

  @Command
  fun keepAwake(invoke: Invoke) {
    val on = invoke.parseArgs(SwitchArgs::class.java).on
    activity.runOnUiThread {
      if (on) {
        activity.window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
      } else {
        activity.window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
      }
      invoke.resolve()
    }
  }

  @Command
  fun fullscreen(invoke: Invoke) {
    val on = invoke.parseArgs(SwitchArgs::class.java).on
    activity.runOnUiThread {
      val bars = WindowCompat.getInsetsController(activity.window, activity.window.decorView)
      bars.systemBarsBehavior =
        WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
      if (on) {
        bars.hide(WindowInsetsCompat.Type.systemBars())
      } else {
        bars.show(WindowInsetsCompat.Type.systemBars())
      }
      invoke.resolve()
    }
  }

  /** Moves a received file into the phone's downloads, under a free name. */
  @Command
  fun keepFile(invoke: Invoke) {
    val args = invoke.parseArgs(KeepArgs::class.java)
    thread {
      try {
        keep(File(args.path), args.name)
        invoke.resolve()
      } catch (error: Exception) {
        // Without the text: it may name the person's file.
        invoke.reject("the downloads did not take the file: ${error.javaClass.simpleName}")
      }
    }
  }

  private fun keep(file: File, name: String) {
    val content = activity.contentResolver
    val extension = File(name).extension.lowercase()
    val entry = ContentValues().apply {
      put(MediaColumns.DISPLAY_NAME, name)
      put(
        MediaColumns.MIME_TYPE,
        MimeTypeMap.getSingleton().getMimeTypeFromExtension(extension)
          ?: "application/octet-stream",
      )
      put(MediaColumns.RELATIVE_PATH, Environment.DIRECTORY_DOWNLOADS)
      put(MediaColumns.IS_PENDING, 1)
    }
    val place = content.insert(Downloads.EXTERNAL_CONTENT_URI, entry)
      ?: throw IOException("no place")
    try {
      val out = content.openOutputStream(place) ?: throw IOException("no stream")
      out.use { file.inputStream().use { from -> from.copyTo(it) } }
      content.update(place, ContentValues().apply { put(MediaColumns.IS_PENDING, 0) }, null, null)
    } catch (error: Exception) {
      content.delete(place, null, null)
      throw error
    }
  }

  // --- the key hosts know this device by -----------------------------------
  //
  // iroh signs with it, so it cannot stay in the keystore itself. It lies in
  // the application's own storage, sealed by a key that does. There are two:
  // the guest's, whose name is empty, and the host's. The passwords of the
  // computers this phone goes to are kept the same way (ADR 0217).

  private val kept = activity.getSharedPreferences("identity", Context.MODE_PRIVATE)

  private fun keystore() = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }

  @Command
  fun loadIdentity(invoke: Invoke) {
    try {
      val name = invoke.parseArgs(IdentityArgs::class.java).name
      val sealed = kept.getString("sealed$name", null)?.let { Base64.decode(it, Base64.NO_WRAP) }
      val seal = keystore().getKey(SEAL + name, null) as SecretKey?
      val key = if (sealed == null || seal == null) null else {
        val cipher = Cipher.getInstance(CIPHER)
        cipher.init(Cipher.DECRYPT_MODE, seal, GCMParameterSpec(TAG_BITS, sealed, 0, NONCE_BYTES))
        String(cipher.doFinal(sealed, NONCE_BYTES, sealed.size - NONCE_BYTES), Charsets.US_ASCII)
      }
      invoke.resolve(JSObject().apply { put("key", key) })
    } catch (error: Exception) {
      invoke.reject("the keystore did not open the key: ${error.javaClass.simpleName}")
    }
  }

  @Command
  fun storeIdentity(invoke: Invoke) {
    try {
      val args = invoke.parseArgs(IdentityArgs::class.java)
      val key = requireNotNull(args.key)
      val seal = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore").run {
        init(
          KeyGenParameterSpec.Builder(
            SEAL + args.name,
            KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
          )
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .build(),
        )
        generateKey()
      }
      val cipher = Cipher.getInstance(CIPHER)
      cipher.init(Cipher.ENCRYPT_MODE, seal)
      val sealed = cipher.iv + cipher.doFinal(key.toByteArray(Charsets.US_ASCII))
      if (!kept.edit().putString("sealed${args.name}", Base64.encodeToString(sealed, Base64.NO_WRAP)).commit()) {
        throw IOException("not written")
      }
      invoke.resolve()
    } catch (error: Exception) {
      invoke.reject("the keystore did not keep the key: ${error.javaClass.simpleName}")
    }
  }

  @Command
  fun forgetIdentity(invoke: Invoke) {
    try {
      val name = invoke.parseArgs(IdentityArgs::class.java).name
      if (!kept.edit().remove("sealed$name").commit()) {
        throw IOException("not written")
      }
      keystore().run { if (containsAlias(SEAL + name)) deleteEntry(SEAL + name) }
      invoke.resolve()
    } catch (error: Exception) {
      invoke.reject("the keystore did not forget the key: ${error.javaClass.simpleName}")
    }
  }

  internal companion object {
    const val LOCAL_NETWORK = "localNetwork"
    const val NOTIFICATIONS = "notifications"
    private const val LOCAL_NETWORK_SINCE = 37
    private const val SEAL = "lumepeer-identity"
    private const val CIPHER = "AES/GCM/NoPadding"
    private const val NONCE_BYTES = 12
    private const val TAG_BITS = 128
  }
}
