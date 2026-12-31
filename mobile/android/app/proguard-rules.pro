# JNA references desktop-only AWT types in com.sun.jna.Native$AWT, which never exist on Android.
-dontwarn java.awt.**

# libjnidispatch.so JNI code resolves JNA class names (e.g. com.sun.jna.Native) and reflected
# method/field names directly; Library method names bind to native symbols and Structure fields
# map to C struct layout. JNA itself is ~220 KB jar.
-keep class com.sun.jna.** { *; }
-keep interface * extends com.sun.jna.Library { *; }
-keep interface * extends com.sun.jna.Callback { *; }
-keepclasseswithmembernames,includedescriptorclasses class * { native <methods>; }
-keepattributes *Annotation*,Signature,InnerClasses,EnclosingMethod,Exceptions

# UniFFI generated bindings: JNA Library interface, RustBuffer/ForeignBytes structures,
# foreign callback structs/proxies, and FfiConverter objects used by generated Kotlin glue.
-keep class uniffi.rustchat_lite_ffi.** { *; }
-keepclassmembers class uniffi.rustchat_lite_ffi.** { *; }
# Compile-time-only animal_sniffer annotation referenced by JNA/TLS bytecode; absent at runtime.
-dontwarn org.codehaus.mojo.animal_sniffer.IgnoreJRERequirement
