import android.content.*;
import android.os.*;

/** Puts text on an emulator's clipboard and marks it private, like an authenticator does. Run as the shell user. */
public class Copy {
    public static void main(String[] a) throws Exception {
        Looper.prepareMainLooper();
        Class<?> t = Class.forName("android.app.ActivityThread");
        Context c = (Context) t.getMethod("getSystemContext").invoke(t.getMethod("systemMain").invoke(null));
        c = c.createPackageContext("com.android.shell", 0);
        ClipData d = ClipData.newPlainText("code", a[0]);
        PersistableBundle b = new PersistableBundle();
        b.putBoolean("android.content.extra.IS_SENSITIVE", true);
        d.getDescription().setExtras(b);
        c.getSystemService(ClipboardManager.class).setPrimaryClip(d);
        System.out.println("copied");
        System.exit(0);
    }
}
