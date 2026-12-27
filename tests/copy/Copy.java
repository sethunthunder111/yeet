import android.content.*;
import android.os.*;
import java.lang.reflect.Method;

/** Puts text on an emulator's clipboard and marks it private, like an authenticator does. Run as the shell user. */
public class Copy {
    public static void main(String[] a) {
        try {
            ClipData d = ClipData.newPlainText("code", a[0]);
            PersistableBundle b = new PersistableBundle();
            b.putBoolean("android.content.extra.IS_SENSITIVE", true);
            d.getDescription().setExtras(b);
            IBinder s = (IBinder) Class.forName("android.os.ServiceManager").getMethod("getService", String.class).invoke(null, "clipboard");
            Object c = Class.forName("android.content.IClipboard$Stub").getMethod("asInterface", IBinder.class).invoke(null, s);
            for (Method m : c.getClass().getMethods()) {
                if (!m.getName().equals("setPrimaryClip")) continue;
                // clip, package, maybe a tag, user, maybe a device
                Class<?>[] t = m.getParameterTypes();
                Object[] v = new Object[t.length];
                boolean named = false;
                for (int i = 0; i < t.length; i++) {
                    if (t[i] == ClipData.class) v[i] = d;
                    else if (t[i] == String.class && !named) { v[i] = "com.android.shell"; named = true; }
                    else if (t[i] == int.class) v[i] = 0;
                }
                m.invoke(c, v);
                System.out.println("copied");
                return;
            }
            System.out.println("no such call");
        } catch (Throwable e) {
            Throwable r = e;
            while (r.getCause() != null) r = r.getCause();
            System.out.println("failed: " + r);
        }
    }
}
