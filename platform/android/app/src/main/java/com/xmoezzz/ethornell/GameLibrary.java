package com.xmoezzz.ethornell;

import android.content.Context;
import android.content.SharedPreferences;
import android.net.Uri;
import android.os.Build;
import android.os.Environment;
import android.os.storage.StorageManager;
import android.os.storage.StorageVolume;
import android.provider.DocumentsContract;

import androidx.documentfile.provider.DocumentFile;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.Map;

/**
 * Linked games keep their original paths. Copied games live in games/.
 * Each game keeps its saves in the app's internal storage.
 */
final class GameLibrary {
    static final int ENCODING_SHIFT_JIS = 0;
    static final int ENCODING_GBK = 1;

    private static final String LINK_PREFIX = "linked:";
    static final String EXTERNAL_STORAGE_PROVIDER = "com.android.externalstorage.documents";

    private final Context context;
    private final SharedPreferences prefs;

    GameLibrary(Context context) {
        this.context = context.getApplicationContext();
        this.prefs = this.context.getSharedPreferences("games", Context.MODE_PRIVATE);
    }

    boolean hidpiText() {
        return prefs.getBoolean("hidpiText", false);
    }

    void setHidpiText(boolean enabled) {
        prefs.edit().putBoolean("hidpiText", enabled).apply();
    }

    File gamesDir() {
        File base = context.getExternalFilesDir(null);
        if (base == null) {
            base = context.getFilesDir();
        }
        File dir = new File(base, "games");
        //noinspection ResultOfMethodCallIgnored
        dir.mkdirs();
        return dir;
    }

    File userDir(String game) {
        File dir = new File(new File(context.getFilesDir(), "userdata"), game);
        //noinspection ResultOfMethodCallIgnored
        dir.mkdirs();
        return dir;
    }

    /** Games copied into the library and games linked by their original paths. */
    List<String> games() {
        List<String> names = new ArrayList<>();
        File[] dirs = gamesDir().listFiles(File::isDirectory);
        if (dirs != null) {
            for (File dir : dirs) {
                if (isGame(dir)) {
                    names.add(dir.getName());
                }
            }
        }
        for (Map.Entry<String, ?> entry : prefs.getAll().entrySet()) {
            if (entry.getKey().startsWith(LINK_PREFIX) && entry.getValue() instanceof String) {
                String name = entry.getKey().substring(LINK_PREFIX.length());
                if (!names.contains(name)) {
                    names.add(name);
                }
            }
        }
        names.sort(String.CASE_INSENSITIVE_ORDER);
        return names;
    }

    static boolean isGame(File dir) {
        File[] archives = dir.listFiles(file -> isArchiveName(file.getName()) && file.isFile());
        return archives != null && archives.length > 0;
    }

    private static boolean isArchiveName(String name) {
        return name != null && name.toLowerCase(Locale.ROOT).endsWith(".arc");
    }

    private static boolean hasArchives(DocumentFile[] children) {
        for (DocumentFile child : children) {
            if (isArchiveName(child.getName()) && child.isFile()) {
                return true;
            }
        }
        return false;
    }

    File gameDir(String game) {
        String linkedPath = prefs.getString(LINK_PREFIX + game, null);
        return linkedPath == null ? new File(gamesDir(), game) : new File(linkedPath);
    }

    boolean isLinked(String game) {
        return prefs.contains(LINK_PREFIX + game);
    }

    String linkFolder(DocumentFile source) throws IOException {
        File directory = localDirectory(source.getUri());
        if (!isGame(directory)) {
            throw new IOException(context.getString(R.string.link_folder_unavailable));
        }
        String label = directory.getName();
        synchronized (GameLibrary.class) {
            if (gamesDir().getCanonicalFile().equals(directory.getParentFile())) {
                return label;
            }
            for (Map.Entry<String, ?> entry : prefs.getAll().entrySet()) {
                if (entry.getKey().startsWith(LINK_PREFIX)
                        && directory.getPath().equals(entry.getValue())) {
                    return entry.getKey().substring(LINK_PREFIX.length());
                }
            }
            String name = availableName(label);
            if (!prefs.edit().putString(LINK_PREFIX + name, directory.getPath()).commit()) {
                throw new IOException(context.getString(R.string.link_save_failed));
            }
            return name;
        }
    }

    private File localDirectory(Uri document) throws IOException {
        if (!EXTERNAL_STORAGE_PROVIDER.equals(document.getAuthority())) {
            throw new IOException(context.getString(R.string.link_local_only));
        }
        String id = DocumentsContract.getDocumentId(document);
        int separator = id.indexOf(':');
        if (separator <= 0 || separator == id.length() - 1) {
            throw new IOException(context.getString(R.string.link_local_only));
        }
        String volume = id.substring(0, separator);
        File storageRoot = storageRoot(volume);
        if (storageRoot == null) {
            throw new IOException(context.getString(R.string.link_local_only));
        }

        File canonicalRoot = storageRoot.getCanonicalFile();
        File directory = new File(canonicalRoot, id.substring(separator + 1)).getCanonicalFile();
        if (!directory.toPath().startsWith(canonicalRoot.toPath()) || directory.equals(canonicalRoot)) {
            throw new IOException(context.getString(R.string.link_folder_unavailable));
        }
        return directory;
    }

    private File storageRoot(String volumeId) {
        if ("primary".equalsIgnoreCase(volumeId)) {
            return Environment.getExternalStorageDirectory();
        }
        StorageManager manager = context.getSystemService(StorageManager.class);
        if (manager != null && Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            for (StorageVolume volume : manager.getStorageVolumes()) {
                if (volumeId.equalsIgnoreCase(volume.getUuid())) {
                    return volume.getDirectory();
                }
            }
        }
        return null;
    }

    private String availableName(String label) {
        String name = label;
        for (int number = 2; isLinked(name) || new File(gamesDir(), name).exists(); number++) {
            name = label + " (" + number + ")";
        }
        return name;
    }

    int textEncoding(String game) {
        return prefs.getInt("encoding:" + game, ENCODING_SHIFT_JIS);
    }

    void setTextEncoding(String game, int encoding) {
        prefs.edit().putInt("encoding:" + game, encoding).apply();
    }

    void delete(String game) {
        synchronized (GameLibrary.class) {
            if (isLinked(game)) {
                prefs.edit().remove(LINK_PREFIX + game).apply();
                return;
            }
            deleteTree(new File(gamesDir(), game));
            prefs.edit().remove("encoding:" + game).apply();
        }
    }

    interface Progress {
        void copied(String name);
    }

    /** Finds a game in the selected folder or in exactly one of its immediate children. */
    DocumentFile findImportFolder(Uri treeUri) throws IOException {
        DocumentFile tree = DocumentFile.fromTreeUri(context, treeUri);
        if (tree == null || !tree.isDirectory()) {
            throw new IOException(context.getString(R.string.import_invalid_folder));
        }

        DocumentFile[] children = tree.listFiles();
        if (hasArchives(children)) {
            return tree;
        }

        DocumentFile match = null;
        for (DocumentFile child : children) {
            if (child.isDirectory() && hasArchives(child.listFiles())) {
                if (match != null) {
                    throw new IOException(context.getString(R.string.import_multiple_folders));
                }
                match = child;
            }
        }
        if (match == null) {
            throw new IOException(context.getString(R.string.import_no_archives));
        }
        return match;
    }

    /** Copies the game into games/ and returns its new name. */
    String importFolder(DocumentFile source, Progress progress) throws IOException {
        String name = source.getName();
        if (name == null) {
            name = "game";
        }
        File staging = new File(gamesDir(), ".import-" + System.nanoTime());
        try {
            copyTree(source, staging, progress);
            if (!isGame(staging)) {
                throw new IOException(context.getString(R.string.import_no_archives));
            }
            synchronized (GameLibrary.class) {
                File target = new File(gamesDir(), availableName(name));
                if (!staging.renameTo(target)) {
                    throw new IOException("cannot create " + target);
                }
                return target.getName();
            }
        } finally {
            deleteTree(staging);
        }
    }

    private void copyTree(DocumentFile src, File dst, Progress progress) throws IOException {
        if (!dst.mkdirs() && !dst.isDirectory()) {
            throw new IOException("cannot create " + dst);
        }
        for (DocumentFile child : src.listFiles()) {
            String name = child.getName();
            if (name == null || name.equals(".") || name.equals("..")) {
                continue;
            }
            File out = new File(dst, name);
            if (child.isDirectory()) {
                copyTree(child, out, progress);
            } else if (child.isFile()) {
                progress.copied(name);
                try (InputStream in = context.getContentResolver().openInputStream(child.getUri());
                        OutputStream os = new FileOutputStream(out)) {
                    if (in == null) {
                        throw new IOException("cannot read " + name);
                    }
                    byte[] buffer = new byte[1 << 16];
                    for (int n; (n = in.read(buffer)) > 0; ) {
                        os.write(buffer, 0, n);
                    }
                }
            }
        }
    }

    private static void deleteTree(File file) {
        File[] children = file.listFiles();
        if (children != null) {
            for (File child : children) {
                deleteTree(child);
            }
        }
        //noinspection ResultOfMethodCallIgnored
        file.delete();
    }
}
