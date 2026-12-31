package io.github.spolzermod.yamusicrs;

import android.app.Activity;
import android.content.ContentResolver;
import android.database.Cursor;
import android.net.Uri;
import android.os.ParcelFileDescriptor;
import android.provider.DocumentsContract;
import java.io.File;
import java.io.FileInputStream;
import java.io.InputStream;
import java.io.OutputStream;

/** Чтение и запись файлов кэша в дереве SAF без AndroidX. */
public final class LikedStore {
    private static final String[] EXTS = { "mp3", "m4a", "aac", "flac" };

    private LikedStore() {}

    public static String defaultDir(Activity activity) {
        File dir = activity.getExternalFilesDir(null);
        if (dir == null) {
            dir = activity.getFilesDir();
        }
        File liked = new File(dir, "liked");
        liked.mkdirs();
        return liked.getAbsolutePath();
    }

    public static String folderLabel(String treeUri) {
        if (treeUri == null || treeUri.isEmpty()) {
            return "";
        }
        Uri tree = Uri.parse(treeUri);
        String id = DocumentsContract.getTreeDocumentId(tree);
        int colon = id.indexOf(':');
        String path = colon >= 0 ? id.substring(colon + 1) : id;
        return path.isEmpty() ? id : path;
    }

    /** Имена готовых файлов кэша, по одному в строке. */
    public static String listNames(Activity activity, String treeUri) {
        StringBuilder out = new StringBuilder();
        forEachChild(activity.getContentResolver(), Uri.parse(treeUri), (id, name, size) -> {
            if (cacheName(name) && size > 0) {
                if (out.length() > 0) {
                    out.append('\n');
                }
                out.append(name);
            }
        });
        return out.toString();
    }

    public static int openReadFd(Activity activity, String treeUri, String name) {
        String docId = findExact(activity.getContentResolver(), Uri.parse(treeUri), name);
        if (docId == null) {
            return -1;
        }
        Uri tree = Uri.parse(treeUri);
        Uri doc = DocumentsContract.buildDocumentUriUsingTree(tree, docId);
        try {
            ParcelFileDescriptor pfd = activity.getContentResolver().openFileDescriptor(doc, "r");
            return pfd == null ? -1 : pfd.detachFd();
        } catch (Exception e) {
            return -1;
        }
    }

    public static boolean deleteStem(Activity activity, String treeUri, String stem) {
        ContentResolver r = activity.getContentResolver();
        Uri tree = Uri.parse(treeUri);
        boolean any = false;
        for (String ext : EXTS) {
            any |= deleteExact(r, tree, stem + "." + ext);
        }
        any |= deleteExact(r, tree, stem + ".part");
        for (String ext : EXTS) {
            any |= deleteExact(r, tree, stem + "." + ext + ".part");
        }
        return any;
    }

    public static void clear(Activity activity, String treeUri) {
        ContentResolver r = activity.getContentResolver();
        Uri tree = Uri.parse(treeUri);
        forEachChild(r, tree, (id, name, size) -> {
            if (cacheName(name) || (name != null && name.endsWith(".part"))) {
                try {
                    DocumentsContract.deleteDocument(r, DocumentsContract.buildDocumentUriUsingTree(tree, id));
                } catch (Exception ignored) {
                }
            }
        });
    }

    /** Скопировать готовый файл в дерево: сначала `name.part`, потом переименовать. */
    public static boolean importFile(Activity activity, String treeUri, String name, String srcPath) {
        ContentResolver r = activity.getContentResolver();
        Uri tree = Uri.parse(treeUri);
        String part = name + ".part";
        deleteExact(r, tree, part);
        deleteExact(r, tree, name);
        Uri dest = null;
        try {
            Uri parent = DocumentsContract.buildDocumentUriUsingTree(tree, DocumentsContract.getTreeDocumentId(tree));
            dest = DocumentsContract.createDocument(r, parent, "application/octet-stream", part);
            if (dest == null) {
                return false;
            }
            try (InputStream in = new FileInputStream(srcPath); OutputStream out = r.openOutputStream(dest, "w")) {
                if (out == null) {
                    DocumentsContract.deleteDocument(r, dest);
                    return false;
                }
                byte[] buf = new byte[64 * 1024];
                int n;
                while ((n = in.read(buf)) > 0) {
                    out.write(buf, 0, n);
                }
                out.flush();
            }
            Uri renamed = DocumentsContract.renameDocument(r, dest, name);
            if (renamed == null) {
                DocumentsContract.deleteDocument(r, dest);
                return false;
            }
            return true;
        } catch (Exception e) {
            if (dest != null) {
                try {
                    DocumentsContract.deleteDocument(r, dest);
                } catch (Exception ignored) {
                }
            }
            deleteExact(r, tree, part);
            deleteExact(r, tree, name);
            return false;
        }
    }

    private static boolean cacheName(String name) {
        if (name == null || name.endsWith(".part")) {
            return false;
        }
        int dot = name.lastIndexOf('.');
        if (dot <= 0) {
            return false;
        }
        String ext = name.substring(dot + 1);
        for (String known : EXTS) {
            if (known.equals(ext)) {
                return true;
            }
        }
        return false;
    }

    private static boolean deleteExact(ContentResolver r, Uri tree, String name) {
        String docId = findAny(r, tree, name);
        if (docId == null) {
            return false;
        }
        try {
            return DocumentsContract.deleteDocument(r, DocumentsContract.buildDocumentUriUsingTree(tree, docId));
        } catch (Exception e) {
            return false;
        }
    }

    private static String findExact(ContentResolver r, Uri tree, String name) {
        return find(r, tree, name, true);
    }

    private static String findAny(ContentResolver r, Uri tree, String name) {
        return find(r, tree, name, false);
    }

    private static String find(ContentResolver r, Uri tree, String name, boolean nonempty) {
        final String[] found = { null };
        forEachChild(r, tree, (id, display, size) -> {
            if (found[0] == null && name.equals(display) && (!nonempty || size > 0)) {
                found[0] = id;
            }
        });
        return found[0];
    }

    private interface Child {
        void accept(String id, String name, long size);
    }

    private static void forEachChild(ContentResolver r, Uri tree, Child child) {
        String treeId = DocumentsContract.getTreeDocumentId(tree);
        Uri children = DocumentsContract.buildChildDocumentsUriUsingTree(tree, treeId);
        try (Cursor c = r.query(children, new String[] {
                DocumentsContract.Document.COLUMN_DOCUMENT_ID,
                DocumentsContract.Document.COLUMN_DISPLAY_NAME,
                DocumentsContract.Document.COLUMN_SIZE
        }, null, null, null)) {
            if (c == null) {
                return;
            }
            while (c.moveToNext()) {
                long size = c.isNull(2) ? 0 : c.getLong(2);
                child.accept(c.getString(0), c.getString(1), size);
            }
        } catch (Exception ignored) {
        }
    }
}
