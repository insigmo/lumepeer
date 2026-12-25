# Add project specific ProGuard rules here.
# You can control the set of applied configuration files using the
# proguardFiles setting in build.gradle.
#
# For more details, see
#   http://developer.android.com/guide/developing/tools/proguard.html

# If your project uses WebView with JS, uncomment the following
# and specify the fully qualified class name to the JavaScript interface
# class:
#-keepclassmembers class fqcn.of.javascript.interface.for.webview {
#   public *;
#}

# Uncomment this to preserve the line number information for
# debugging stack traces.
#-keepattributes SourceFile,LineNumberTable

# If you keep the line number information, uncomment this to
# hide the original source file name.
#-renamesourcefileattribute SourceFile

# The QR scanner's library makes these by name, with the constructor its own
# rules forget to keep: without it the first scan ends the application.
-keep class * implements com.google.firebase.components.ComponentRegistrar {
    <init>();
}

# The functions host.rs has for these are looked up by name (ADR 0212).
-keep class io.insigmo.lumepeer.Phone {
    native <methods>;
}
