plugins { id("com.android.application"); id("org.jetbrains.kotlin.android") }
android {
    namespace = "frozen.sample"
    compileSdk = 35
    buildToolsVersion = "35.0.0"
    ndkVersion = "27.2.12479018"
    defaultConfig { applicationId = "frozen.sample"; minSdk = 24; targetSdk = 35; versionCode = 2; versionName = "1.1.0" }
    sourceSets["main"].assets.srcDir("../../Samples/World")
    buildTypes { release { isMinifyEnabled = false; signingConfig = signingConfigs.getByName("debug") } }
    compileOptions { sourceCompatibility = JavaVersion.VERSION_17; targetCompatibility = JavaVersion.VERSION_17 }
    kotlinOptions { jvmTarget = "17" }
}
dependencies { implementation(project(":Engine")) }
