package com.xmoezzz.ethornell;

import android.Manifest;
import android.app.Activity;
import android.app.AlertDialog;
import android.content.ActivityNotFoundException;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Environment;
import android.os.Handler;
import android.os.Looper;
import android.provider.DocumentsContract;
import android.provider.Settings;
import android.widget.ArrayAdapter;
import android.widget.Button;
import android.widget.ListView;
import android.widget.Switch;
import android.widget.TextView;

import androidx.documentfile.provider.DocumentFile;

import java.util.List;

/** The game list: import a folder, pick a game, set its text encoding. */
public final class LauncherActivity extends Activity {
    private static final int REQUEST_IMPORT = 1;
    private static final int REQUEST_LINK = 2;
    private static final int REQUEST_STORAGE = 3;
    private static final String PENDING_ACTION = "pendingStorageAction";

    private String pendingGame;

    private GameLibrary library;
    private ArrayAdapter<String> adapter;
    private TextView empty;
    private final Handler ui = new Handler(Looper.getMainLooper());

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        setContentView(R.layout.activity_launcher);
        library = new GameLibrary(this);
        if (savedInstanceState != null) {
            pendingGame = savedInstanceState.getString(PENDING_ACTION);
        }

        TextView hint = findViewById(R.id.hint);
        hint.setText(getString(R.string.games_folder_hint, library.gamesDir().getAbsolutePath()));
        empty = findViewById(R.id.empty);
        Switch hidpiText = findViewById(R.id.hidpi_text);
        hidpiText.setChecked(library.hidpiText());
        hidpiText.setOnCheckedChangeListener((button, checked) -> library.setHidpiText(checked));

        Button linkButton = findViewById(R.id.link_button);
        linkButton.setOnClickListener(v -> checkDirectAccess(null));
        Button importButton = findViewById(R.id.import_button);
        importButton.setOnClickListener(v -> pickFolder(REQUEST_IMPORT));

        adapter = new ArrayAdapter<>(this, android.R.layout.simple_list_item_1);
        ListView list = findViewById(R.id.games);
        list.setAdapter(adapter);
        list.setOnItemClickListener((parent, view, position, id) -> play(adapter.getItem(position)));
        list.setOnItemLongClickListener((parent, view, position, id) -> {
            options(adapter.getItem(position));
            return true;
        });
    }

    @Override
    protected void onResume() {
        super.onResume();
        refresh();
    }

    private void refresh() {
        List<String> games = library.games();
        adapter.clear();
        adapter.addAll(games);
        empty.setVisibility(games.isEmpty() ? TextView.VISIBLE : TextView.GONE);
    }

    @Override
    protected void onSaveInstanceState(Bundle outState) {
        super.onSaveInstanceState(outState);
        outState.putString(PENDING_ACTION, pendingGame);
    }

    private boolean hasDirectAccess() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            return Environment.isExternalStorageManager();
        }
        return checkSelfPermission(Manifest.permission.READ_EXTERNAL_STORAGE)
                == PackageManager.PERMISSION_GRANTED;
    }

    private void checkDirectAccess(String game) {
        if (hasDirectAccess()) {
            continueDirectAccess(game);
            return;
        }
        new AlertDialog.Builder(this)
                .setTitle(R.string.link_permission_title)
                .setMessage(Build.VERSION.SDK_INT >= Build.VERSION_CODES.R
                        ? R.string.link_permission_message : R.string.link_legacy_permission_message)
                .setNegativeButton(android.R.string.cancel, null)
                .setPositiveButton(R.string.link_permission_action, (dialog, which) -> {
                    pendingGame = game;
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                        Uri packageUri = Uri.fromParts("package", getPackageName(), null);
                        Intent intent = new Intent(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION, packageUri);
                        try {
                            startActivityForResult(intent, REQUEST_STORAGE);
                        } catch (ActivityNotFoundException unavailable) {
                            startActivityForResult(new Intent(Settings.ACTION_MANAGE_ALL_FILES_ACCESS_PERMISSION),
                                    REQUEST_STORAGE);
                        }
                    } else {
                        requestPermissions(new String[]{Manifest.permission.READ_EXTERNAL_STORAGE}, REQUEST_STORAGE);
                    }
                })
                .show();
    }

    private void continueDirectAccess(String game) {
        if (game == null) {
            pickFolder(REQUEST_LINK);
        } else {
            play(game);
        }
    }

    private void pickFolder(int requestCode) {
        Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT_TREE);
        if (requestCode == REQUEST_LINK) {
            Uri internalStorage = DocumentsContract.buildDocumentUri(
                    GameLibrary.EXTERNAL_STORAGE_PROVIDER, "primary:");
            intent.putExtra(DocumentsContract.EXTRA_INITIAL_URI, internalStorage);
        }
        startActivityForResult(intent, requestCode);
    }

    private void onStorageResult() {
        String game = pendingGame;
        pendingGame = null;
        if (hasDirectAccess()) {
            continueDirectAccess(game);
        }
    }

    @Override
    public void onRequestPermissionsResult(int requestCode, String[] permissions, int[] grantResults) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults);
        if (requestCode == REQUEST_STORAGE) {
            onStorageResult();
        }
    }

    private void play(String game) {
        if (library.isLinked(game) && !hasDirectAccess()) {
            checkDirectAccess(game);
            return;
        }
        Intent intent = new Intent(this, GameActivity.class);
        intent.putExtra(GameActivity.EXTRA_GAME, game);
        startActivity(intent);
    }

    private void options(String game) {
        String[] encodings = {getString(R.string.encoding_sjis), getString(R.string.encoding_gbk)};
        int remove = library.isLinked(game) ? R.string.link_remove : R.string.delete;
        new AlertDialog.Builder(this)
                .setTitle(game)
                .setSingleChoiceItems(encodings, library.textEncoding(game), (dialog, which) -> {
                    library.setTextEncoding(game, which);
                    dialog.dismiss();
                })
                .setNegativeButton(remove, (dialog, which) -> confirmDelete(game))
                .setPositiveButton(android.R.string.cancel, null)
                .show();
    }

    private void confirmDelete(String game) {
        boolean linked = library.isLinked(game);
        int message = linked ? R.string.link_remove_confirm : R.string.delete_confirm;
        int button = linked ? R.string.link_remove : R.string.delete;
        new AlertDialog.Builder(this)
                .setMessage(getString(message, game))
                .setPositiveButton(button, (dialog, which) -> {
                    library.delete(game);
                    refresh();
                })
                .setNegativeButton(android.R.string.cancel, null)
                .show();
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (requestCode == REQUEST_STORAGE) {
            onStorageResult();
            return;
        }
        boolean linked = requestCode == REQUEST_LINK;
        if ((!linked && requestCode != REQUEST_IMPORT) || resultCode != RESULT_OK || data == null) {
            return;
        }
        Uri tree = data.getData();
        if (tree == null) {
            return;
        }
        AlertDialog progress = showImportProgress(R.string.import_checking);
        new Thread(() -> {
            DocumentFile source;
            try {
                source = library.findImportFolder(tree);
                if (source.getParentFile() != null) {
                    String name = source.getName();
                    ui.post(() -> confirmNestedImport(progress, source, name, linked));
                    return;
                }
            } catch (Exception e) {
                finishImport(progress, e);
                return;
            }
            addGame(source, progress, linked);
        }, "find-game").start();
    }

    private AlertDialog showImportProgress(int title) {
        return new AlertDialog.Builder(this)
                .setTitle(title)
                .setMessage("")
                .setCancelable(false)
                .show();
    }

    private void confirmNestedImport(AlertDialog progress, DocumentFile source, String name,
            boolean linked) {
        if (isFinishing() || isDestroyed()) {
            return;
        }
        progress.dismiss();
        int named = linked ? R.string.link_nested_folder : R.string.import_nested_folder;
        int unnamed = linked ? R.string.link_nested_unnamed : R.string.import_nested_unnamed;
        int action = linked ? R.string.link_action : R.string.import_action;
        new AlertDialog.Builder(this)
                .setTitle(R.string.import_game_found)
                .setMessage(name == null ? getString(unnamed) : getString(named, name))
                .setNegativeButton(android.R.string.cancel, null)
                .setPositiveButton(action, (dialog, which) -> {
                    AlertDialog adding = showImportProgress(R.string.import_checking);
                    new Thread(() -> addGame(source, adding, linked), "add-game").start();
                })
                .show();
    }

    private void addGame(DocumentFile source, AlertDialog progress, boolean linked) {
        Exception failure = null;
        try {
            if (linked) {
                library.linkFolder(source);
            } else {
                ui.post(() -> progress.setTitle(R.string.importing));
                library.importFolder(source, name -> ui.post(() -> progress.setMessage(name)));
            }
        } catch (Exception e) {
            failure = e;
        }
        finishImport(progress, failure);
    }

    private void finishImport(AlertDialog progress, Exception failure) {
        ui.post(() -> {
            if (isFinishing() || isDestroyed()) {
                return;
            }
            progress.dismiss();
            if (failure == null) {
                refresh();
                return;
            }
            String message = failure.getMessage();
            new AlertDialog.Builder(this)
                    .setTitle(R.string.import_failed)
                    .setMessage(message == null ? failure.toString() : message)
                    .setPositiveButton(android.R.string.ok, null)
                    .show();
        });
    }
}
