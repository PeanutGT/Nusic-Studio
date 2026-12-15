# Nusic Studio

本機音樂編輯製作桌面 app（Windows + NVIDIA），AI 生成（ACE-Step 1.5）是其中一項工具：不太懂音樂的人可以從描述或範本開始，懂的人可以從自己的譜、MIDI 或錄音開始，再剪輯、編曲、混音與母帶。由 [music-studio skill](https://github.com/PeanutGT/NutsSkills/tree/main/skills/music-studio) 重寫而來：Tauri 2（Rust）+ React，Python 只負責執行 ACE-Step。

> 目前是 **A5 安裝與發佈**：安裝檔從 GitHub Releases 下載，第一次啟動有安裝精靈，自動下載 uv、ACE-Step 1.5、PyTorch 與模型並檢查顯示卡（可中斷後續傳，也可指定已裝好的 ACE-Step）；之後的新版本會在 app 裡提示並自動更新。A4 介面：建立／作品庫／設定三個分頁，底部是佇列。建立頁有樂器晶片、進階欄位、每首單獨的生成參數，右邊即時顯示會送給 ACE-Step 的 caption 與參數；設定頁有常用設定、風格庫編輯、所有生成參數的分層表。作品庫可以搜尋、加最愛，並沿用 E1 的波形、播放、版本 A/B 與非破壞編輯。後製與品檢（A3）照舊：響度是一次線性增益，不壓縮動態；音訊全部在 Rust 處理，不需要 ffmpeg。E2 一鍵母帶在編輯器裡：選響度預設（影片 -14／遊戲 -16／背景 -18 LUFS）就能試聽母帶後的結果，並列出母帶前後的整合響度、真峰值、響度範圍與自動品檢；品檢發現的開頭／結尾靜音、中間靜音、結尾被切斷可一鍵加進編輯清單修正。進階裡可手動開啟 Punch（2:1 壓縮＋前瞻限幅），預設仍是線性增益。E3 多軌混音是新的「混音」分頁：從左邊的作品庫把版本拖進 2–8 條軌道，每軌有音量、聲相、靜音、獨奏，片段可左右拖、換軌、裁切、調增益與淡入淡出，同一軌重疊的部分自動等功率交叉淡化；整個混音可套 E2 的母帶，匯出混音檔，也可同時匯出各軌 stems（不經母帶、從 0 秒對齊）。混音專案自動存檔，可復原／重做。E4 音色（EQ）：編輯器和混音的每條軌道都能選音色預設（溫暖、明亮、柔化高頻、減少混濁、加強低頻、切除超低頻、收音機）或自己調五段 EQ（低切、低頻、中頻、高頻、高切），即時看到頻率響應曲線與 4 kHz 以上能量的百分比；品檢「高頻能量偏低」可在一鍵母帶的建議修正裡直接套「明亮」。E5 進階編輯：編輯器和混音軌道可畫音量自動化；編輯器顯示偵測到的 BPM、調性與拍點（選取可對齊拍點）；編輯清單和混音可存成有名字的版本並還原；選一段用 AI 重畫，或整首用新描述翻奏（產生新作品，原作品不動）；也可把一首分成鼓、貝斯、其他、人聲四軌（demucs，第一次使用時安裝約 80 MB），再一鍵開成新混音。E6a 頻譜圖：編輯器可把波形切換成頻譜圖（30 Hz–20 kHz 對數軸、-100～0 dBFS 色階），游標處顯示時間、頻率與音量。E6c 內建效果：編輯器和混音每軌都能開壓縮、延遲（可依 BPM 換算拍值、可左右交替）與殘響，各有預設，順序固定在 EQ 之後。E6b 節拍格線：混音可設定或偵測速度與拍號，時間尺顯示小節、軌道畫拍線，片段可對齊拍子；在時間尺上拖曳設定循環區段；節拍器只出現在試聽、不進匯出。E6b 節拍格線：混音可設定或偵測速度與拍號，時間尺顯示小節、軌道畫拍線，片段可對齊拍子；在時間尺上拖曳設定循環區段；節拍器只出現在試聽、不進匯出。E6d MIDI 軌：混音可加 MIDI 軌，用鋼琴捲簾畫音符、選 General MIDI 樂器或鼓組，在電腦上以 SoundFont 合成（預設音色庫 GeneralUser GS，第一次使用時下載約 32 MB），可匯入／匯出 .mid。E6g 細分軌（專業模式）：同一首用多個模型分軌（demucs、BS-RoFormer SW），鼓再分成大鼓、小鼓、筒鼓、鈸，人聲分主唱與和聲，結果排成比較表（每格有響度、能量占比與和其餘部分的相關係數，可單獨聽），每列挑一個版本，加上殘差軌讓加總等於原曲，建立成新作品。E7d 細分軌轉 MIDI：細分出的大鼓、小鼓等用起音偵測直接放在對應的 GM 鼓鍵（不需要模型），主唱、和聲、弦樂、銅管、木管、合成器各有轉譜器與預設樂器；同一軌可同時跑兩個轉譜器（例如鋼琴的 basic-pitch 與 Transkun、鼓件的 ADTOF 與起音偵測），並列音符數、音域、chroma r 或起音對齊後選一個建立混音。

## 里程碑

| | 內容 | 狀態 |
|---|---|---|
| A0 | 骨架：Tauri + React、Windows CI、安裝檔 | ✅ |
| A1 | 引擎橋接：啟動／監控／取消 ACE-Step worker | ✅ |
| A2 | 核心搬家：設定、參數目錄、風格／情緒／詞庫、規劃、佇列、作品庫 | ✅ |
| A3 | 後製與品檢：線性增益響度、品檢、匯出 | ✅ |
| E1 | 聽與剪的基礎：波形、播放、版本 A/B、區段選取、非破壞編輯清單＋復原／重做、調參即時試聽（作品庫試聽從 A4 移到這裡） | ✅ |
| A4 | 完整介面：建立頁進階、佇列、設定頁參數表 | ✅ |
| A5 | 安裝與發佈：首次啟動精靈、安裝檔、Releases、自動更新 | ✅ |
| E2 | 一鍵母帶：預設、前後響度／真峰值／品檢對照 | ✅ |
| E3 | 簡易多軌混音：2–8 軌、音量／聲相／靜音／獨奏、交叉淡化、混音與 stems 匯出 | ✅ |
| E4 | 預設效果組：EQ 與一鍵音色（溫暖、明亮、柔化高頻…） | ✅ |
| E5 | 進階編輯：音量自動化、局部重畫／cover、BPM／調性偵測、專案存檔、分軌 | 🛠 已合併，待實測 |
| E6 | 完整 DAW 化：頻譜圖、節拍格線與節拍器、內建效果、MIDI 軌與鋼琴捲簾、錄音、VST3／CLAP 外掛、E6g 細分軌（多模型分軌比較表、鼓與人聲再細分、殘差軌）（範圍見計畫） | 🚧 開發中（E6g 🛠 已合併，待實測） |
| E7 | 音訊轉 MIDI：先分軌、再逐軌轉譜（鼓 ADTOF、鋼琴 Transkun、其他 basic-pitch），結果成為可編輯的 MIDI 軌並匯出多軌 .mid；E7d 細分軌轉譜（鼓件起音偵測、主唱／和聲與抽出的樂器各有轉譜器與 GM 樂器，同一軌可比較多個轉譜器）（範圍見計畫） | 🚧 開發中（E7d 🛠 已合併，待實測） |
| G0 | base 模型實測：lego／extract／complete 在 4 GB 上的時間、VRAM 與品質（決定 G2–G4 做法） | ⏳ 規劃中 |
| G1 | 照譜演奏：MIDI 軌經 SoundFont 合成後用 AI 翻奏成指定風格，多個保留強度並列比較 | 🛠 已合併，待實測 |
| H2 | 和弦軌與音階輔助：和弦進行、調內音標示、由和弦產生伴奏型 MIDI | 🛠 已合併，待實測 |
| G2 | 加一條樂器：在既有曲子上生成單一樂器的新軌（lego，或 turbo＋分軌過濾） | 🛠 已合併，待實測（實驗性，待 G0） |
| G3 | 補完伴奏：從一條錄音、旋律或 MIDI 生成完整伴奏並分軌放進混音（complete，或 turbo cover） | 🛠 已合併，待實測（實驗性，待 G0） |
| H1 | 新手模式與專業模式：設定裡切換，新手模式收起進階參數、效果細節與外掛，按鈕寫出做什麼、每步附一句說明；不改專案資料 | 🛠 已合併，待實測 |
| H3 | 引導式流程：依用途從描述一路到分軌、混音、母帶、匯出 | 🛠 已合併，待實測 |
| G4 | AI 抽軌（extract），併入 E6g 細分軌：從「其他」抽出弦樂、銅管、木管、合成器，和其他模型的結果並列比較 | 🛠 已合併，待實測（實驗性，待 G0） |
| H4 | 混音量測建議：每軌響度、頻段重疊，一鍵套用的 EQ／音量建議 | 🛠 已合併，待實測 |
| G5 | 寫譜輸入：MusicXML 匯入（.musicxml／.mxl）、鋼琴捲簾旁的唯讀五線譜、逐音輸入（鍵盤、畫面按鍵、MIDI 鍵盤）、單軌 MusicXML 匯出 | 🛠 已合併，待實測 |

⏳ 規劃中、🚧 開發中、🛠 已合併待 Peanut 實測、✅ 驗收通過。驗收條件沿用 NutsSkills `skills/music-studio/progress.md` 的「App 路線」，之後進度只記在這裡。E 系列（剪輯與混音）的範圍、順序與待決事項見 [docs/editing-mixing-plan.md](docs/editing-mixing-plan.md)。G 系列（把生成放進製作流程）與 H 系列（新手輔助）的內容、順序與驗收見 [docs/creation-plan.md](docs/creation-plan.md)。

## 範例

用 Nusic Studio 產生的曲子（風格「lo-fi」，約 4 分 8 秒，未再後製）：

- [▶ 試聽 lo-fi-chill_v2.mp3](https://github.com/PeanutGT/Nusic-Studio/raw/main/docs/samples/lo-fi-chill_v2.mp3)（瀏覽器會直接播放；檔案在 [docs/samples/](docs/samples/)）

送給 ACE-Step 的 caption：`lo-fi hip hop, instrumental, Rhodes piano, minor seventh and ninth chords, low drone, calm, soothing, peaceful, nostalgic, warm, sentimental, melancholic, wistful, bittersweet`

## 安裝

1. 到 [Releases](https://github.com/PeanutGT/Nusic-Studio/releases/latest) 下載 `Nusic Studio_<版本>_x64-setup.exe` 執行。沒有程式碼簽章，第一次安裝 SmartScreen 會警告，按「其他資訊 → 仍要執行」。裝在目前使用者底下，不需要系統管理員權限。
2. 第一次開啟會跑安裝精靈：選「自動安裝」（約需 25 GB，下載 ACE-Step、PyTorch 與模型）或「使用已經裝好的 ACE-Step」。中途關掉或失敗，再按一次會從中斷處繼續。
3. 之後啟動時若有新版本，畫面上方會出現「下載並安裝」；也可以在「設定 → 更新」手動檢查。

需求：Windows 10/11、NVIDIA 顯示卡（顯存 4 GB 以上）與新版驅動程式。

## 開發

需要 Node.js 22、Rust stable，以及 [Tauri 的系統需求](https://tauri.app/start/prerequisites/)。

```bash
npm install
npm run tauri dev        # 開發模式
npm run tauri build      # 建置 Windows 安裝檔（NSIS）
cd src-tauri && cargo test
```

## 結構

| 路徑 | 內容 |
|---|---|
| `src/` | React + TypeScript 前端；介面字串集中在 `src/i18n/` |
| `src-tauri/` | Rust 後端（Tauri 2）；`src/engine/` 啟動／監控／取消 Python worker；`src/setup/` 是首次啟動精靈的安裝流程；`src/studio/` 是從 skill 移植的設定、參數目錄、風格庫、規劃、佇列、作品庫；`src/studio/post/` 是後製、響度與品檢 |
| `src-tauri/resources/defaults/` | 內建資料：設定、參數目錄、風格、情緒、流程、詞庫（取自 skill v3.7）。使用者的覆寫放在作品資料夾的 `config.json`、`styles/` 等，和 skill 相同 |
| `src-tauri/resources/ace_worker.py` | 跑 ACE-Step 的常駐 worker（取自 skill v3.7，JSON lines 走 stdin／stdout） |
| `golden/` | v3.7 skill 的對照資料，給 Rust 版對照測試用（見 `golden/README.md`） |
| `tools/export_golden.py` | 從 skill 重新匯出對照資料 |

CI（`.github/workflows/ci.yml`）在 Windows 上跑型別檢查、`cargo test`，並建置安裝檔，安裝檔可在該次 Actions 執行的 Artifacts 下載。發佈新版（打 tag → Releases → 自動更新）見 [docs/releasing.md](docs/releasing.md)。

## 授權

自 0.9.0 起為自用授權（source-available，非開源）：可下載、執行、閱讀原始碼供個人非商業使用；未經作者書面同意，不得修改、散布或商用。全文見 [LICENSE](LICENSE)。0.8.x 以前已發佈的版本維持當時的 Apache-2.0。第三方元件（basic-pitch、ADTOF、LAME 等）沿用各自授權，見 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。
