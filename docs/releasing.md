# 發佈新版

安裝檔放在 GitHub Releases；已安裝的 app 啟動時讀
`https://github.com/PeanutGT/Nusic-Studio/releases/latest/download/latest.json`，
有新版本就提示「下載並安裝」。更新檔用 Tauri 的更新簽章驗證（不是 Windows 程式碼簽章，免費）。

## 一次性設定：更新簽章金鑰

在自己的電腦產生一組金鑰（會要你設密碼）：

```bash
npx tauri signer generate -w nusic-studio-updater.key
```

- 公鑰（`nusic-studio-updater.key.pub` 的內容）貼到 `src-tauri/tauri.conf.json` 的 `plugins.updater.pubkey` 並提交。公鑰可以公開。
- 私鑰與密碼放在 repo 的 Actions secrets（私鑰不要提交、不要貼到任何對話或 issue）：

| Secret | 內容 |
|---|---|
| `TAURI_SIGNING_PRIVATE_KEY` | 私鑰檔（`*.key`）的完整內容 |
| `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | 私鑰密碼 |

GitHub → Settings → Secrets and variables → Actions → New repository secret。

私鑰要另外備份（例如密碼管理器）。**弄丟私鑰，已安裝的 app 就無法再自動更新**，只能換新金鑰並請使用者手動重裝一次。

`pubkey` 是空的或 secrets 沒設時，Release 工作流程會直接失敗並說明原因。換金鑰的步驟同上。

## 每次發佈

1. 三個地方的版本號改成一樣（`cargo test` 會檢查）：`src-tauri/tauri.conf.json`、`src-tauri/Cargo.toml`、`package.json`（再跑一次 `npm install` 更新 `package-lock.json`）。
2. 合併進 `main`，CI 綠燈。
3. 打 tag 並推上去，tag 要和版本號一致：

   ```bash
   git tag v0.5.0
   git push origin v0.5.0
   ```

4. Actions 的 **Release** 工作流程會：檢查 tag、跑測試、建置並簽章 NSIS 安裝檔、建立 GitHub Release（附安裝檔、`.sig`、`latest.json`）。
5. Release 的說明文字就是 app 裡「更新內容」顯示的文字，可以在 workflow 的 `releaseBody` 改，或發佈後在 GitHub 上編輯（`latest.json` 裡的說明不會跟著變）。

## 測試自動更新

1. 發佈 `vX.Y.Z`，從 Release 下載安裝檔裝好。
2. 版本號加一（例如 `X.Y.Z+1`），照上面流程再發佈一次。
3. 開啟已安裝的舊版：上方會出現「有新版本」，按「下載並安裝」，app 會關閉、安裝、重新開啟，標題列的版本號變成新版本。

更新安裝模式是 `passive`（只顯示進度條，不用按下一步）。更新會關閉 app，佇列中的生成會中斷，app 會先問過。
