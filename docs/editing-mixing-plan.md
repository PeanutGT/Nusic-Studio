# 剪輯與混音計畫（E 系列）

定位：**輕量的「整理＋混音＋一鍵母帶」工作台，不是完整 DAW**。生成完直接聽、挑版本、剪、混、母帶、匯出。完整 DAW 功能不是不做，而是排在後面（E6）；E7 把生成的音訊轉成 MIDI。

> 2026-12-12 更新：整體定位改為「音樂編輯製作程式，生成是其中一項工具」，E6 已補成完整 DAW。生成如何進入製作流程（照譜演奏、加一條樂器、補完伴奏）與新手輔助見 [creation-plan.md](creation-plan.md)。

這份計畫來自 2026-12 對 Audacity、BandLab、GarageBand、Soundtrap、Ocenaudio、Reaper、Suno Studio 的功能比較，對照本 repo 現況整理而成。

## 為什麼這樣排

- 目前最大缺口是**聽得到、看得到**：app 沒有播放與波形。所有編輯都建立在它上面，所以先做 E1，而且作品庫試聽從 A4 併進 E1，不重複做。
- 底層已有大半：Rust 端能解碼／匯出四種格式、EBU R128 響度與真峰值、淡入淡出、裁靜音、依小節補長／裁短、無縫循環、七項品檢（`src-tauri/src/studio/post/`）。E2 一鍵母帶幾乎只差介面與預設。
- 4GB 顯卡要留給 ACE-Step，所以**所有編輯與混音都在 CPU（Rust）做**。ACE-Step 1.5 的 turbo／sft 只支援 text2music、cover、repaint（extract／lego／complete 需要 base 模型），所以 4GB 路線的 AI 編輯只有 repaint 與 cover。
- A4（完整介面）和 A5（安裝與發佈）仍照原計畫在 v1 前完成；E2 之後都排在 A5 之後。

## 里程碑內容

| | 內容 | 驗收重點 |
|---|---|---|
| E1 | 波形（Rust 算峰值）、播放、游標與區段選取、同一首多版本 A/B 切換、非破壞編輯清單（刪除區段、靜音區段、淡入淡出、增益）、復原／重做、調參即時試聽 | 在 4GB 卡生成時同時播放與預覽順暢；試聽到的和匯出的逐樣本一致；原檔不被動到 |
| E2 | 3–4 個母帶預設（顯示前後 LUFS、真峰值、品檢結果）；品檢結果可一鍵套用建議修正 | 預設不壓縮動態（線性增益）；Punch 風格需要限幅器／壓縮，僅放進階、手動開啟（見「已決定」） |
| E3 | 2–8 軌，作品庫拖進軌道；每軌音量、聲相、靜音、獨奏、片段移動與交叉淡化；混音匯出與各軌 stems 匯出 | 混音預覽與匯出同一套 Rust 演算法 |
| E4 | EQ 與預設效果組；「發悶」品檢可直接建議對應預設 | 設定即時試聽 |
| E5 | 音量自動化線、局部重畫與 cover、BPM／調性偵測、專案存檔與版本歷史、分軌 | repaint 與分軌需先在 4GB 上實測耗時與品質 |
| E6 | 頻譜圖、節拍格線與節拍器、內建效果、MIDI 軌與鋼琴捲簾、錄音、第三方外掛（見「E6 範圍」） | 每項一個 PR；全部在 CPU（Rust）渲染，試聽＝匯出 |

仍然不做：雲端同步與協作、Loop／取樣庫商店（沒有服務端；內容是生成的）。

## 技術決定（E1 起適用）

- **Rust 是唯一的渲染者。** 編輯清單（來源檔＋操作陣列）由 Rust 套用，產出預覽用的暫存 WAV 與波形峰值，前端只負責播放與繪圖。這樣預覽與匯出走同一套程式，不會聽到和匯出不一致。解碼、淡化、增益都沿用 `post/` 現有實作。
- **非破壞式。** 原始版本檔不動；編輯清單以 JSON 存在作品資料夾，匯出時才寫新檔。復原／重做是清單的歷史堆疊。
- 前端 CSP 已含 `asset:`，暫存 WAV 用 Tauri 的 asset 協定載入。

## 已決定

- **限幅器／壓縮**：預設維持線性增益（沿用 v3.7，不壓縮動態）。一鍵母帶的「Punch」風格需要限幅器或壓縮，只放在進階、需手動開啟，不影響預設輸出（2026-12-05 決定）。

- **E6g 細分軌**（2026-12-15，自主決定，見「E6g 實作」）：不另裝外掛，RoFormer／MDX23C 的模型碼內建、沿用 E5 外掛的 demucs 與 julius；社群權重從固定版本的 Hugging Face 鏡像下載並核對 SHA-256，網址可改、可自備；r 定義為這軌與「混音 − 這軌」的波形相關；殘差用解碼後的分軌計算，讓加總誤差只剩一次 24-bit 量化；結果作品的 task type 用 `stems` 讓既有流程直接可用；比較表只在專業模式顯示。

## E2 實作（2026-12）

- 母帶＝響度預設（`postprocess.loudness_presets`）＋風格。Natural（預設）就是原本的 `loudnorm`：一次線性增益，受真峰值上限限制。Punch：先以 2:1、軟膝 6 dB 壓縮高於整合響度 +2 dB 的部分，再增益到目標，最後用 5 ms 前瞻限幅器壓在上限（最多 6 dB）；不到目標時回報差距（`src-tauri/src/studio/post/dynamics.rs`）。
- 試聽與匯出共用 `ops::process`：編輯清單 → 作品的工作流程步驟（含循環、淡出等）→ 母帶，所以前後數字與聽到的就是匯出的內容（`src-tauri/src/studio/master.rs`、指令 `master_preview`）。
- 建議修正只列出匯出後仍會存在的問題（例如工作流程已淡出就不再建議淡出），以編輯操作加進非破壞清單，可復原。
- 母帶選擇在 app 開著時依作品保留，匯出列會改用它。

## E3 實作（2026-12）

- 混音專案存在 `<作品資料夾>/mixes/<id>.json`，匯出在 `<作品資料夾>/mixes/<id>/`；刪除混音會把兩者移到 `trash`，作品庫的原檔不動（`src-tauri/src/studio/mix.rs`）。
- 片段＝某個作品版本（套用它在 E1 存的編輯清單）的一段：時間軸位置、素材起點、長度、增益、淡入淡出。同一軌重疊的片段自動交叉淡化：後一段淡入、前一段淡出，長度等於重疊（自己設的淡化較長時用自己的），曲線沿用編輯器的 sin／cos，所以兩段相加功率不變。
- 每軌：增益 -60～+12 dB、聲相（平衡式：置中兩聲道都是 1，往一邊轉時另一邊線性降到 0，不會放大）、靜音、獨奏（有獨奏時只播獨奏的軌）。最多 8 軌、每軌 64 段、混音最長 20 分鐘。
- 試聽與匯出共用 `render_mix`：各軌相加 → 有選母帶時走 E2 的 `ops::process`（同一套響度預設與 Natural／Punch）。stems 逐軌用同一個 `add_track` 渲染、不經母帶、和混音等長，從 0 秒對齊，匯出格式取 `export_formats` 的第一個；靜音或空的軌不輸出。
- 解碼過的版本放在有上限（約 380 MB）的快取，調音量、聲相時不重新解碼。release 版實測：4 軌、5.8 分鐘的混音，試聽一次約 1.6 秒，加母帶約 2.5 秒（含響度量測與寫試聽檔）。

## E4 實作（2026-12）

- EQ 固定五段：低切（12 dB／八度）、低頻架、中頻鐘形（Q 1.0）、高頻架、高切（12 dB／八度），都是 RBJ 雙二階濾波器，增益 -12～+12 dB；0 dB 的段與 0 Hz 的切不運算（`src-tauri/src/studio/post/eq.rs`）。
- 編輯器：EQ 是編輯清單裡的一個操作（`{"op":"eq", ...}`），套在整首，和其他編輯一樣存檔、復原、試聽＝匯出；介面一次只保留一個 EQ，改設定是就地取代。滑桿拖動時只重畫曲線，放開才重算試聽。
- 混音：每軌可選 EQ（`tracks[].eq`），在軌道音量與聲相之前，試聽、匯出與 stems 都套用；沒有 EQ 的混音檔格式不變。
- 預設在 `postprocess.tone_presets`（可在工作區 config.json 覆寫），每個預設存成實際數值，之後改預設不會改變已存的編輯。品檢 `dull` 在母帶後仍存在時，建議修正會提供 `postprocess.dull_fix_tone`（預設 `bright`：高頻架 +4 dB @ 3.5 kHz）。
- 編輯器顯示編輯後與原檔的「4 kHz 以上能量」百分比（和品檢 `dull` 同一個量測，門檻 1%）。

## E5 實作（2026-12）

- **分軌**：demucs 4.1.0（htdemucs，可選 htdemucs_ft），做成外掛：`uv pip install --python <ACE-Step 的 Python> --target <引擎資料夾>/stems/site --no-deps demucs julius lameenc sphn`，約 80 MB，沿用 ACE-Step 環境的 PyTorch，不必再裝一份 4 GB 的 PyTorch（`src-tauri/src/studio/stems.rs`、`resources/stems_worker.py`）。來源是套用編輯清單後的版本；結果是一個新作品，四個版本依序是鼓、貝斯、其他、人聲（48 kHz FLAC，經過自動品檢），所以編輯器、混音與匯出都能直接用；可一鍵開一個四軌的新混音。運算「自動」在顯存剩 1.5 GB 以上用 GPU，生成進行中改用 CPU。MSI（RTX 3050 4GB、i5-12450H）實測 120 秒曲子：htdemucs GPU 20.7 秒（多用約 0.9 GB 顯存）、CPU 52.7 秒；htdemucs_ft GPU 34.1 秒。模型第一次使用時從 Hugging Face 下載（htdemucs 84 MB）。
- **AI 重畫（repaint）與翻奏（cover）**：編輯器選一段（至少 1 秒）重畫，或整首用新的 caption 翻奏；都是一般的佇列工作，產生新作品，原作品不動（`src-tauri/src/studio/aiedit.rs`、指令 `enqueue_ai_edit`）。來源是套用編輯清單後的版本（不含母帶），先寫成 24-bit WAV，開工時移進新作品資料夾成為 `source.wav`；worker 收到 `task: {type, src_audio, start, end, strength}`，照 ACE-Step 自己 UI 的做法送 `task_type`、`src_audio`、`instruction`（TASK_INSTRUCTIONS）、repaint 的 `repainting_start/end` 與 `chunk_mask_mode="explicit"`、cover 的 `audio_cover_strength`（預設 0.5）。這兩種任務 ACE-Step 不跑語言模型，所以不載入 LM；長度跟來源相同。新作品沿用來源的風格、BPM、調性、品質、生成參數與工作流程，作品庫標示「重畫自／翻奏自」。MSI（RTX 3050 4 GB、turbo 8 步、int8、DiT 卸載到 CPU）實測 120 秒來源、單次啟動（含載入模型）：重畫 15 秒 116.5 秒、重畫 30 秒 121.3 秒、翻奏 78.3 秒，VRAM 峰值 3725 MiB，ACE-Step 沒有忽略任何欄位。擴散本身只有約 5.5 秒，大部分時間花在 DiT 在 CPU 與 GPU 之間搬移（30～67 秒，重畫越長越久）。重畫範圍外與原曲的差異是均勻的 -19.3 dB（VAE 重新編解碼的損失，時間沒有位移、接縫處沒有突變），範圍內是新內容。
- **專案存檔與版本歷史**：混音本來就自動存檔，編輯清單也是；E5 加上「儲存版本」：可命名的快照，混音存在 `mixes/<id>.versions/<n>.json`，編輯清單存在 `<作品>/edits/v<N>.versions/<n>.json`（`src-tauri/src/studio/versions.rs`）。還原前先把目前狀態存成自動版本，再把版本內容當成一次普通修改套用，所以也能用復原撤回。每個最多 100 個版本，超過時先刪最舊的自動版本。刪除混音時版本資料夾一起移到 `trash`。混音另可「另存複本」。
- **音量自動化**：以點描述的增益包絡線，點與點之間以 dB 直線變化，第一個點之前、最後一個點之後維持該點的值；每點 -60～+12 dB，最多 256 點（`src-tauri/src/studio/post/automation.rs`）。編輯器裡是編輯清單的 `{"op":"volume","points":[...]}`，一律放在清單最後，所以時間就是畫面上波形的時間；之後再刪除區段，點會跟著左移，被刪掉的部分在切點變成階梯。混音裡是每軌的 `tracks[].automation`（混音時間軸），在 EQ 之後、軌道音量與聲相之前，試聽、匯出與 stems 都套用。點一下加點、拖動移動、雙擊或右鍵刪除，放開滑鼠才重算試聽。
- **BPM／調性偵測**：Rust 端（`src-tauri/src/studio/post/musical.rs`），先把音訊平均降到約 24 kHz。速度＝頻譜通量的起音強度做自相關（50–220 BPM，偏好 120 BPM 附近，用來分辨一倍與兩倍速），拋物線內插到 0.1 BPM；拍點是讓最多起音能量落在該週期上的相位。調性＝65 Hz–2.1 kHz 的 12 音級能量（每格先正規化），和 Krumhansl–Kessler 大小調樣板在 24 個調做皮爾森相關，列最高與次高。分析的是套用編輯清單後的音訊（指令 `music_analyze`），編輯器顯示偵測值、相關係數與生成設定，波形上畫拍點，可勾「選取對齊拍點」。實測：一首要求 72 BPM／C major 的 120 秒生成曲，讀到 71.0 BPM、C Major（r 0.91）。

## E6 範圍（2026-12 規劃）

E6 把工作台補成能從零編曲的 DAW，但守住前面的技術決定：**Rust 是唯一的渲染者**、非破壞編輯、顯卡留給 ACE-Step（4 GB）。所以每項都做成編輯清單操作或混音專案的欄位，由同一套 Rust 程式產生試聽與匯出。依相依性排序，每項一個 branch 與 PR：

| | 內容 | 做法 |
|---|---|---|
| E6a 頻譜圖 | 編輯器可切換波形／頻譜圖；游標處顯示頻率與音量 | Rust 做短時傅立葉轉換（對數頻率軸、dB 色階），送 8-bit 強度矩陣給前端畫；分析的是套用編輯清單後的音訊 |
| E6b 節拍格線與節拍器 | 混音有速度與拍號（預設取第一段的偵測 BPM），時間尺改顯示小節／拍，片段拖曳可對齊拍，區段循環播放，節拍器 | 速度存進混音檔；節拍器只加在試聽，不進匯出 |
| E6c 內建效果 | 壓縮、延遲（可對齊速度）、殘響，套在編輯器（編輯清單操作）與混音每軌（EQ 之後） | 壓縮沿用 E2 的 `dynamics.rs`；延遲、殘響（Freeverb 類）新寫在 `post/`；每種效果有預設值組 |
| E6d MIDI 軌與鋼琴捲簾 | 混音可加 MIDI 軌：鋼琴捲簾畫音符（音高、起點、長度、力度，對齊 E6b 格線），選 General MIDI 樂器；匯入／匯出 .mid | Rust 用 SoundFont 合成（rustysynth，純 Rust），SoundFont 第一次使用時下載，也可指定自己的 .sf2；MIDI 軌和音訊軌一樣走 EQ、效果、自動化與母帶 |
| E6e 錄音 | 從麥克風或線路輸入錄成新作品；在混音裡邊播邊錄到某一軌（疊錄），有輸入音量表 | Rust 用 cpal 同時播放與錄音，以樣本數對齊，另有可調的延遲補償；錄音檔是 48 kHz 24-bit WAV，之後就是一般作品 |
| E6f 第三方外掛 | 載入 VST3 與 CLAP 效果外掛（之後可加樂器外掛），打開外掛自己的視窗調整，套在編輯器與混音每軌的效果鏈；外掛設定（狀態）存在編輯清單／混音檔 | 外掛在**獨立的外掛主機行程**裡載入與渲染（app 附帶的小執行檔），外掛當掉只結束那個行程，app 顯示錯誤並略過該外掛；試聽與匯出都透過同一個主機行程以離線方式渲染，所以仍是試聽＝匯出。外掛視窗由主機行程開成獨立視窗。掃描 Windows 標準外掛資料夾（`%COMMONPROGRAMFILES%\VST3`、`%COMMONPROGRAMFILES%\CLAP`），可加自訂資料夾 |

E6f 的取捨（Peanut 2026-12-06 決定做完整第三方外掛）：外掛的輸出由外掛決定，本 repo 只能保證「同一份外掛狀態、同一個主機行程渲染」的試聽與匯出一致，無法像內建效果一樣用單元測試驗證逐樣本結果；含隨機性或依即時時間運作的外掛可能每次渲染略有不同。E6f 排在最後，先完成 E6a–E6e 的內建流程。E6g 細分軌（多模型比較、殘差軌、G4 AI 抽軌）見「E6g 實作」。其他之後再評估的：時間伸縮與移調、MIDI 鍵盤即時輸入。

## E6a 實作（2026-12）

- **頻譜圖**：編輯器的「顯示」可切換波形／頻譜圖，選擇會記住。分析的是畫面上正在播放的試聽檔（編輯後或母帶後），所以看到的就是聽到的；指令 `spectrogram` 只讀試聽暫存資料夾裡的檔案（`src-tauri/src/studio/post/spectrogram.rs`）。
- 4096 點 Hann 視窗 FFT；每一欄是該時段內最多 8 個 FFT 的平均功率，每一列取頻帶內最強的 bin（頻帶比 bin 窄的低頻列改用內插），所以單一音高讀得到它的位準。縱軸 256 列、30 Hz 到 20 kHz（或 Nyquist）對數分布；色階 -100～0 dBFS（滿刻度正弦波＝0 dB），以 8-bit 傳給前端。欄數＝畫面寬度的實際像素（以 256 為級距，最多 2048）。
- 游標移到頻譜圖上顯示時間、頻率與該點 dBFS；選取、拍點、播放位置照常畫在上面。release 版 113 秒的曲子、2048 欄約 0.04 秒（8 執行緒）。

## E6b 實作（2026-12）

- 混音檔多了 `tempo`（`bpm` 20–300、`beats_per_bar` 1–16、`offset`＝小節起點秒數）與 `loop`（循環區段 `[起, 迄]`），沒有這兩個欄位的舊混音照常讀取（`src-tauri/src/studio/mix.rs`）。
- 「偵測速度」用選取的片段（沒選時用最早開始的片段）跑 E5 的 `music_analyze`（沒給編輯清單時用該版本存檔的清單，和片段播放的一致），BPM 取到 0.1，第一個在片段範圍內的拍點換算到混音時間軸後當作小節起點。也可手動設定速度、拍號（2/4–12/4）與起點。
- 時間尺有速度時改顯示小節編號（標籤至少相隔約 40 px），軌道背景畫小節線與拍線（拍線間距小於 8 px 時不畫）。「對齊拍子」打開時，拖曳片段、從作品庫放入片段、拖出循環區段都對齊最近的拍；沒有速度時照舊對齊 0.05 秒。
- 在時間尺上拖曳設定循環區段：播放到終點跳回起點，按播放時若播放位置不在區段內會從起點開始。
- 節拍器只加在試聽檔（`src-tauri/src/studio/post/metronome.rs`）：每拍一個 30 ms 衰減正弦波，約 -10 dBFS，小節第一拍 1.5 kHz、其他拍 1 kHz。響度、峰值等讀數在加節拍器之前量測；匯出與分軌走 `render_mix`，不會有節拍器。

## E6c 實作（2026-12）

- 三種內建效果，順序固定：壓縮 → 延遲 → 殘響（`src-tauri/src/studio/post/effects.rs`）。編輯器裡是編輯清單的 `{"op":"fx", "compressor":{…}, "delay":{…}, "reverb":{…}}`，一份清單只保留一個、就地修改，和 EQ 一樣放在音量自動化之前；混音裡是每軌的 `tracks[].fx`，在軌道 EQ 之後、音量自動化與軌道音量／聲相之前，試聽、匯出與 stems 都套用。沒開的效果不運算，沒有效果的混音檔格式不變。
- **壓縮**：前饋、雙聲道連動，偵測 5 ms RMS（以滿刻度正弦波為 0 dB），門檻 -60～0 dB、比例 1～20:1、起始 0.1～200 ms、釋放 10～2000 ms、軟膝 0～24 dB、補償增益 0～24 dB。E2 母帶的 Punch 壓縮維持原樣，不共用參數。
- **延遲**：1～2000 ms，回授 0～0.9，回授路徑有單極低通（200 Hz–20 kHz 或關），可左右交替（ping-pong）。時間可用 1/4、附點 1/8、1/8、1/16 拍換算（編輯器用偵測或生成的 BPM，混音用片段作品的 BPM）。
- **殘響**：Freeverb（8 個阻尼梳狀濾波器＋4 個全通濾波器，右聲道錯開 23 樣本），依取樣率縮放長度；空間大小、高頻衰減、效果量、預延遲 0～200 ms、立體寬度。
- 延遲與殘響把效果訊號加在原音上（效果量只調效果部分），尾音在音訊結尾截止，不會加長作品或混音。每種效果有幾個預設（壓縮：輕壓／人聲／鼓組／壓峰值；殘響：小房間／大廳／板式／環境），預設存成實際數值。
- release 版 113 秒曲子跑完整條效果鏈（壓縮＋ping-pong 延遲＋大廳殘響）約 0.34 秒。

## E6d 實作（2026-12）

- **MIDI 軌**：混音軌道多了 `midi`（`program` GM 0–127、`drums` 鼓組、`soundfont` 音色庫檔名、`notes`），有 `midi` 的軌道不能放音訊片段（`src-tauri/src/studio/midi.rs`）。音符時間以拍為單位、從第一小節（E6b 的 `offset`）算起，改速度時音符跟著移動；混音沒有速度時用 120 BPM、4/4、從 0 秒開始。最多 8192 個音符。
- **合成**：Rust 用 rustysynth（純 Rust 的 SoundFont 2 合成器）離線算出音訊，取樣率跟片段相同（只有 MIDI 時 48 kHz），長度到最後一個音符結束再加 2 秒釋放。合成器自己的殘響與合唱關閉，空間感交給 E6c 的效果。算好的 MIDI 音訊有快取（以聲部內容、速度、取樣率為鍵，最多 16 份），所以調音量、聲相不會重新合成。之後和音訊軌一樣走 EQ、效果、自動化、音量／聲相、母帶與 stems。release 版 182 秒、990 個音符的鋼琴聲部約 0.5 秒。
- **音色庫**：放在 `<工作區>/soundfonts/`。預設 GeneralUser GS（約 32 MB，作者授權可自由用於創作與軟體），第一次用到時從作者的 GitHub 下載（可續傳，下載完檢查檔頭是 SoundFont 2）；資料夾裡其他 `.sf2` 可以在每條 MIDI 軌選用。載入的音色庫在記憶體保留最近 2 個（`src-tauri/src/studio/soundfont.rs`）。
- **鋼琴捲簾**：選取 MIDI 軌時出現。C1–C8，點空白處加音符（往右拖拉長），拖音符移動位置與音高，拖右緣改長度，雙擊或右鍵刪除，Delete 刪除選取的音符；格線 1、1/2、1/4、1/3 拍，縮放 16–96 px／拍，可調新音符與選取音符的力度。放開滑鼠才存成一次修改（可復原）。樂器選單依 GM 16 類分組，另有鼓組。軌道上以小橫條顯示音符。
- **匯入／匯出 .mid**：匯入時每個「音軌×頻道」有音符的部分成為一個聲部（頻道 10 是鼓組），第一個聲部放進選取的空 MIDI 軌，其餘各開一條新軌（最多 8 軌）；混音沒有速度時採用檔案的第一個速度。匯出是單一音軌的 Standard MIDI File（480 PPQ），含速度、拍號與樂器。

## E6e 實作（2026-12）

- **錄音**：Rust 用 cpal（Windows 走 WASAPI 共用模式）從輸入裝置錄音（`src-tauri/src/studio/record.rs`），裝置的預設格式照收，轉成立體聲（可選輸入 1、2，或只用輸入 1／輸入 2 放兩邊），停止後以 Catmull-Rom 三次內插轉到 48 kHz，存成新作品的 `recording.wav`（24-bit），跑一般作品的自動檢查；`spec.json` 的 `task` 記錄 `{"type":"record","device":…}`，有混音速度時寫進 `bpm`。單次最長 15 分鐘。
- **疊錄**：勾「疊錄」時，Rust 自己用預設輸出裝置從播放位置播放目前的混音試聽（含節拍器，若有勾選），和錄音同時開始。兩個串流各自回報第一個樣本的擷取時間與預計播出時間（cpal 時間戳，換算到同一個時鐘），錄音第 0 個樣本落在混音時間軸 `播放位置 + (擷取 − 播出)`；驅動程式沒有回報的延遲由「延遲補償」（0–1000 ms）再往前移。落在 0 之前的部分會切掉。
- **放到哪一軌**：錄好就成為新作品，片段放在選取的音訊軌；那段時間那一軌已有片段（重疊會自動交叉淡化），就改放第一條空著的音訊軌，都沒有就新增一軌。位置不對齊格線，保持量到的時間。
- **介面**：混音頁的錄音列有錄音／停止並保留／捨棄、計時、輸入音量表（dBFS，每 80 ms 更新，峰值緩降）、輸入裝置（可重新偵測）、聲道、疊錄、延遲補償；裝置、聲道、疊錄與延遲補償記在本機。裝置中途斷線時保留已錄到的部分。
- **測試**：聲道轉換、重新取樣（長度、音高、位準、誤差）、切掉 0 之前、寫入作品（24-bit 讀回誤差 < 1e-6）都有單元測試；實際錄音要在有麥克風的電腦上跑 `NUSIC_TEST_RECORD=1 cargo test record -- --ignored`。

## E6f 實作（2026-12，第一步：外掛主機與離線渲染）

- **外掛主機行程**：第三方外掛不載入 app 本身，而是由同一個執行檔加 `--plugin-host` 參數啟動的子行程載入（`src-tauri/src/plugin_host/`），所以不必另外打包程式。app 端（`src-tauri/src/studio/plugins.rs`）第一次需要時才啟動它，行程結束後下一次請求會自動重開。兩邊用 stdin/stdout 傳 JSON 行，主機的回覆行都有固定前綴，外掛自己印到 stdout 的文字會被忽略；音訊用暫存檔交換（交錯立體聲 32-bit float）。
- **CLAP** 用 clack-host（提供 log、latency、state、params、audio-ports 主機擴充，渲染前切到 offline 模式）。**VST3** 用 `vst3` 綁定（VST 3.8 起 SDK 為 MIT 授權），自己提供 `IHostApplication`、`IMessage`／`IAttributeList`（component 與 controller 互傳訊息用）、記憶體 `IBStream`，主匯流排設成立體聲（單聲道外掛就給單聲道），以 kOffline 模式處理；狀態存 component 與 controller 兩份，還原時 controller 也會收到 component 的狀態。
- **確定性渲染**：每次渲染都重新載入外掛、還原該欄位存的狀態、以 1024 樣本區塊從頭處理整段，最後去掉外掛回報的延遲樣本數，所以輸出長度不變、和原音對齊，試聽與匯出得到相同結果。app 端依「鏈的內容＋輸入音訊」快取最近 12 次結果，調其他軌時不必重算。
- **容錯**：掃描時某個檔案讓主機當掉，會把那個檔案列入略過清單後重新掃描（最多 12 次），並在結果中標示；渲染時當掉或逾時（60 秒＋每秒音訊 2 秒）只讓這次渲染失敗，錯誤訊息帶主機最後的輸出。
- **掃描**：Windows 掃 `%COMMONPROGRAMFILES%\VST3`、`%COMMONPROGRAMFILES%\CLAP` 與 `%LOCALAPPDATA%\Programs\Common\VST3/CLAP`，可加入其他資料夾（往下找 4 層廠商資料夾）。結果存在 app 資料夾的 `plugins.json`。樂器外掛會列出但還不能用（只有效果）。
- **用在哪裡**：混音每軌的 `tracks[].plugins`（EQ 與內建效果之後、音量自動化之前），編輯器是編輯清單的 `{"op":"plugins","chain":[...]}`（和 EQ 一樣一份清單只有一個、原地修改）。每個欄位存格式、檔案、外掛 id、名稱、略過與外掛狀態（base64）。介面可加入、略過、調順序、移除。
- **測試**：`src-tauri/tests/plugins` 是一個同時匯出 CLAP 與 VST3 的測試增益外掛（狀態＝增益、回報 64 樣本延遲）；`tests/plugin_host.rs` 端到端測掃描、兩種格式的狀態還原、延遲補償、串接、略過、外掛不存在、主機重開與編輯清單。CI（Windows）會先建這個外掛再跑。

## E6f 實作（第二步：外掛視窗）

- **第二個主機行程**：外掛視窗開在另一個同樣以 `--plugin-host` 啟動的行程，和負責渲染的主機分開，所以渲染時視窗不會卡住，視窗裡的外掛當掉也不影響渲染。主機的主執行緒處理 Win32 視窗訊息，請求改在另一條執行緒讀 stdin；有視窗開著時每 15 ms 處理一次。
- **視窗**：主機開一個一般的 Win32 視窗（標題＝外掛名稱，不可拖拉改大小，外掛要求改大小時跟著改），把外掛的介面嵌進去：VST3 用 `IPlugView`（HWND）加上 `IPlugFrame`，CLAP 用 gui 擴充（win32、嵌入式）。同一個欄位再按一次「視窗」只會把視窗帶到前面。目前只支援 Windows；其他系統會回報不支援。
- **調整存回欄位**：VST3 的介面改參數時會呼叫主機的 `IComponentHandler::performEdit`，主機收集後用 32 個樣本的靜音跑一次 `process` 把參數交給音訊端（外掛一次改很多值時，例如換預設，就把 controller 的所有參數一起送）；CLAP 的介面改參數後外掛會要求 `params.flush`，主機在主執行緒呼叫。主機每 400 ms 比對一次外掛狀態，有變就送 `state` 事件，關視窗時送最後的狀態（`closed`）。app 收到後等 0.7 秒沒有新變化才把狀態寫進欄位（一次變更、一次重新渲染），所以試聽與匯出用的就是視窗裡看到的設定。
- **何時關視窗**：使用者關掉、外掛自己關掉、調整鏈的順序或移除外掛、換到別的版本／軌道或離開頁面時都會關；主機行程結束時介面會把所有視窗標成已關閉。
- **已知限制**：復原（Ctrl+Z）不會更新已開著的視窗內容，要關掉再開；外掛的縮放（高 DPI）由 Windows 處理，主機沒有另外設定。
- **測試**：測試外掛加了一個增益參數（CLAP 0–4，VST3 正規化值＝增益／4，VST3 的 controller 值只能經由 `process` 進到音訊端）。`window_edits_come_back_as_state` 以不開視窗的模式模擬「在視窗裡改參數」，確認兩種格式都會送出新狀態、關閉時送出最後狀態、用那份狀態渲染出相同增益；在 Windows 上另外確認真的開視窗時，沒有介面的外掛會得到錯誤訊息而主機仍正常。

## E6g 實作（2026-12）

細分軌：同一首用多個模型分軌、排成比較表、每一列挑一個版本，加上殘差軌建立成新作品。G4（AI 抽軌）是它的實驗層，見 [creation-plan.md](creation-plan.md)「G4 實作」。

- **入口**：編輯器「分軌」區塊下方的「細分軌（多模型比較）」，只在專業模式顯示（H1）。先「用目前版本開新工作階段」：來源是套用編輯清單後的版本（不含母帶），寫成 `<工作區>/finesep/<id>/mix.flac`（24-bit），之後所有分軌與量測都對它算。工作階段存在 `session.json`，每次分軌的候選分軌在 `runs/<r#>/<列>.flac`；原作品不動，工作階段可整個移到 trash（已建立的作品不受影響）。
- **三層**（Peanut 決定的流程；每次分軌是一個 run，同一個工作階段可對同一層跑多個模型來比較）：
  1. 混音 → 4／6 軌：htdemucs、htdemucs_ft、htdemucs_6s（E5／E7b 的 demucs），或 BS-RoFormer SW（6 軌：貝斯、鼓、其他、人聲、吉他、鋼琴）。
  2. 某個 run 的「鼓」→ MDX23C DrumSep（大鼓、小鼓、筒鼓、腳踏鈸、疊音鈸、碎音鈸）；某個 run 的「人聲」→ Mel-RoFormer 卡拉 OK（主唱；和聲＝輸入 − 主唱，所以兩軌加總等於輸入）。
  3. （G4，實驗性）某個 run 的「其他」或原混音 → ACE-Step base 的 extract，一次一類：弦樂、銅管、木管、合成器。
- **靜音略過**：每格量 E7 的 p95 音量（400 ms RMS 視窗的第 95 百分位），低於 -45 dBFS（E7 轉譜的門檻）標成靜音；拿靜音的格子當下一層輸入時，那次 run 直接記成「略過」並寫出它的音量，不跑模型。
- **執行**：worker run 在 app 內排成一列、一次一個（`studio/finesep.rs` 的 `FineSep`，沿用 E5 的 `addon::Runner`；`Runner` 多了 `run_job`，讓同一條執行緒依序跑多個工作，`spawn` 改成呼叫它，行為不變）。運算「自動」跟 E5 一樣：送出時生成佇列在跑就用 CPU。extract run 走生成佇列（和 G2 的 lego 同一條路），打開工作階段（或面板每 1.5 秒更新）時，完成的結果會被讀進工作階段。可取消目前的 run（排隊的一起取消）。
- **worker**（`resources/finesep_worker.py`）：用 ACE-Step 的 Python，PYTHONPATH 最前面是 E5 分軌外掛資料夾（demucs、julius 用來重新取樣），所以**不需要另裝外掛**（但要先裝 E5 的分軌外掛）。BS-RoFormer、Mel-Band RoFormer、MDX23C 的模型程式碼取自 ZFTurbo/Music-Source-Separation-Training（MIT，commit `629c103b`）放在 `resources/finesep/`，改動只有 import 路徑，以及 `_compat.py` 取代 beartype（推論不需要型別檢查）、librosa 的 mel 濾波器組（numpy 重寫，與 librosa 0.11 比對最大差 9e-10）、`prefer_target_instrument` 與 ml_collections 的設定讀取（yaml＋`!!python/tuple`）；rotary-embedding-torch 0.3.5（MIT，MSST 固定的版本）也原樣放進來。需要的套件只剩 ACE-Step 環境已有的 torch、einops、numpy、pyyaml、packaging。推論沿用 MSST 的分段重疊相加（chunk、`num_overlap`、每段頭尾 1/10 線性淡化、兩端 reflect 補邊），GPU 用 fp16 autocast、batch 1。音訊以原始 stereo float32（工作階段取樣率）進出，模型需要 44.1 kHz 時 worker 自己用 julius 轉換再轉回，長度補齊到輸入。
- **模型檔**：demucs 照 E5 由 demucs 自己下載。其他三個是社群模型，第一次使用時下載到 `<引擎資料夾>/finesep/models/<id>/`（`.part` 可續傳），從 Hugging Face 的固定版本鏡像 `Politrees/UVR_resources@929e057b`（repo 標 MIT；原作者未標授權）。網址可在面板改（例如改回原作者的 GitHub release），也可「用自己的檔案」選 .ckpt 與 .yaml。用預設網址時核對大小與 SHA-256，改過網址或自備的檔案標示「未核對」。2026-12-15 經 Hugging Face API 查到的檔案：

  | 模型 | 權重檔 | 位元組 | SHA-256 | 設定檔（位元組） |
  |---|---|---|---|---|
  | BS-RoFormer SW（6 軌） | `models/Roformer/BandSplit/model_BandSplit-Roformer_SW_by-jarredou.ckpt` | 699,412,152 | `24e7d35ee9c64415673d3fd33e06a67cac2c103c5df6267ba1576459c775916e` | `config_BandSplit-Roformer_SW_by-jarredou.yaml`（4,613） |
  | MDX23C DrumSep（aufr33／jarredou，6 軌） | `models/MDX23C/MDX23C-DrumSep-aufr33-jarredou.ckpt` | 437,652,699 | `d2a4aa53eb584d21eead358a4e66d1882ad182911be018f052b5da73be9096d0` | `config_drumsep_mdx23c.yaml`（2,417） |
  | Mel-RoFormer 卡拉 OK（aufr33／viperx） | `models/Roformer/MelBand/mel_band_roformer_karaoke_aufr33_viperx_sdr_10.1956.ckpt` | 913,096,801 | `1de20d459332fe8869aeb01327a31df0032262706e1365114e852dc271779813` | `config_melband_roformer_karaoke_aufr33_viperx_sdr_10.1956.yaml`（1,726） |

  DrumSep 的同一個檔案（相同 SHA-256）也在 `Sucial/MSST-WebUI`，MSST 的預訓練模型表列的原始位置是 jarredou/models 的 GitHub release；卡拉 OK 原本的 `jarredou/aufr33-viperx-karaoke-melroformer-model` repo 現在回 401（已不公開）。SW 的設定是 6 軌、dim 256、depth 12、chunk 588,800 樣本（44.1 kHz 約 13.4 秒）、`num_overlap` 2；DrumSep chunk 130,560、overlap 4；卡拉 OK chunk 352,800、overlap 4、只輸出 Vocals（target）。
- **量測**（Rust，每格在讀進工作階段時算好存起來）：p95 音量（靜音門檻用）、整首 RMS dBFS、整合響度 LUFS、能量占比（這軌能量／原混音能量 %）、**r**＝這軌與「原混音 − 這軌」的皮爾森相關係數（兩聲道所有樣本）。r 的定義理由：兩個分得乾淨的聲源在波形上約不相關（r ≈ 0）；這軌混進別的聲音（漏音），或自己的聲音有一部分留在其他地方，都會讓 r 變正（測試：兩個獨立雜訊各一半，乾淨的 |r| < 0.05；混進 30% 的另一個 r > 0.2；只保留 70% 的自己 r > 0.2）。它是量「這軌和其餘部分有多少共同成分」，不是 SDR。每個 run 另記「未分出 dB」：輸入減去這次所有分軌後的能量相對輸入（-120＝加總剛好等於輸入；extract 只抽一類，數字自然高）。
- **比較表與選用**：列＝分軌（有父子關係：大鼓等屬於鼓、主唱／和聲屬於人聲、弦樂等屬於其他），欄＝完成的 run。每格可「單獨聽」、「聽去掉這軌的混音」（混音 − 這格），另有「聽原混音」；試聽檔寫在預覽資料夾（16-bit WAV）。每列可勾一個或多個格子，勾多個＝取平均（簡單的 ensemble）。不允許同時選一列和它的子列（例如鼓和大鼓），也不允許同一列選兩次；這是依列的定義擋。定義擋不到的重複（例如 4 軌 htdemucs 的「其他」本來就含吉他，又另外選了 6 軌模型的吉他）用量測抓：選用的軌兩兩算波形 r，大於 0.3 就列出「可能是同一個聲音被選了兩次」。選用一改，Rust 就重算選用結果（每軌量測、殘差軌的能量占比與 p95 音量、重疊清單），並記在工作階段裡。
- **建立新作品**：`make_take` 依表格的列順序寫出選用的分軌（FLAC 24-bit），**解碼回來**後才算殘差＝原混音 − Σ 選用，寫成最後一個版本「殘差」，再把所有檔案解碼回來量 |原混音 − Σ 所有版本| 的最大值（線性與 dBFS），寫進 `meta.json` 的 `finesep` 並顯示。因為殘差是用量化後的分軌算的，誤差只剩殘差自己的 24-bit 量化（測試：< 2⁻²²）；殘差超過 ±1 被截掉時這個數字會變大，照實顯示。新作品的 `spec.task.type` 是 `stems`（`model: "finesep"`，列出每列用了哪些 run），所以編輯器、混音、匯出、E7 轉譜都把它當一般分軌作品；「用這個作品開新混音」每個版本一軌。
- **預估時間**：demucs 用 E5／E7-0 實測（htdemucs GPU 20.7 秒、CPU 52.7 秒／120 秒；htdemucs_6s GPU 17.5 秒；htdemucs_ft GPU 34.1 秒）按長度換算；BS-RoFormer SW、DrumSep、卡拉 OK 顯示「未實測」，不編數字；extract 用 G2 的 base 模型估計（未實測）。
- **測試**（`cargo test finesep`，12 個）：列的父子與每個模型的輸出都對到已知列、下載網址都在固定版本鏡像下、SHA-256 長度；量測（乾淨 r ≈ 0、漏音與缺漏都讓 r 變大、正弦波的 RMS、占比、靜音判定）；未分出 dB 與加總誤差；run 的輸入檢查（DrumSep 只吃鼓、extract 吃其他或混音、未完成的輸入、不存在的 run）與靜音略過；選用檢查（重疊、重複、缺格、空）；殘差使加總相等、平均＝ensemble、重複選用被 r 抓到；工作階段建立 → 讀入長短不一的分軌 → 建立作品（版本順序、殘差最後、加總誤差 < 2⁻²²、spec 是 stems、錯誤的選用不留檔案）；extract 的 spec 經過 E5 的來源處理後 worker 收到 `type: extract`、`track` 與 ACE-Step 的 instruction，完成後讀入工作階段、取樣率不同時拒絕；原始 f32 來回、worker 參數；檢查碼（大小、SHA-256、改過網址不核對、下載經暫存檔、自備檔案）；用假 worker 跑兩個排隊的 run（一個成功、一個 OOM 失敗）；以及有 Python＋numpy 時直接跑 worker 的分段重疊相加（三種長度用恆等模型還原輸入，誤差 < 1e-5）、卡拉 OK 的補集命名、mel 濾波器組。
- **限制**：BS-RoFormer、DrumSep、卡拉 OK 在 RTX 3050 4 GB 上的時間、顯存、會不會 OOM 都還沒量（worker 的「自動」在顯存剩 2 GB 以上才用 GPU，這個門檻也待實測校正）；SW 的權重來源與訓練資料不明，所以網址可改。內建的 MSST 版本預設 `zero_dc`（istft 前把 0 Hz 歸零），只影響直流成分。量測只看波形，不是分離品質的標準分數（SDR），比較表的用途是讓人邊聽邊看數字挑。工作階段是在 app 開著時運作的：worker run 在 app 關掉時中斷（重開後那一列停在「進行中」，要重新加入）。E7 轉譜目前只認 drums／bass／other／vocals／guitar／piano，細分出的大鼓等會用 basic-pitch（E7d 再接）。

## 待決事項

1. ~~分軌用哪個模型、在 4GB 上的速度~~：demucs htdemucs，已在 MSI 實測（見 E5 實作）。
2. repaint 在 4GB 上的耗時與品質尚未實測；worker 需要新增任務類型。

## E7 音訊轉 MIDI（2026-12 規劃）

目標：把生成的曲子轉成多軌 MIDI，放進 E6d 的 MIDI 軌（鋼琴捲簾可改、SoundFont 重新合成、匯出 .mid）。Peanut 2026-12-06 決定走**先分軌、再逐軌轉譜**，不用整首一次轉多樂器的 MT3／YourMT3 類模型：每個 stem 只有一種樂器，可以用專門的轉譜模型，也能沿用 E5 分軌與之後的 E6g 細分軌。

流程：作品（套用編輯清單後）→ 分軌（E5 htdemucs 4 軌；之後可選 htdemucs_6s 或 E6g）→ 每軌依類型選轉譜器 → Rust 整理音符（拍子對齊、最短音長、音域）→ 開一個新混音：每個 stem 一條 MIDI 軌（GM 樂器依 stem 預設、可改），原 stem 音訊放在靜音的音訊軌方便對照。原作品不動。

| stem | 預定轉譜器 | 理由 |
|---|---|---|
| 鼓 | ADTOF（PyTorch 移植版，5 類：大鼓、小鼓、筒鼓、腳踏鈸、銅鈸）→ GM 鼓組 | 用真實音樂資料訓練，比 MT3 類的鼓好；備案：E6g DrumSep 再細分 5 軌後在 Rust 做起音偵測 |
| 貝斯、其他、吉他 | basic-pitch（Spotify，約 1.7 萬參數，不分樂器的多音轉譜，含 pitch bend；用 PyTorch 移植版沿用 ACE-Step 的 torch） | 很小、CPU 就快；貝斯限制音域並偏向單音 |
| 鋼琴（6 軌以上才有） | Transkun（MAESTRO v3 音符起點 F1 98.3%、含結束 93.5%，有力度與延音踏板，12.9M 參數） | 鋼琴專用模型明顯比通用的準 |
| 人聲 | SOME（OpenVPI，MIT，歌聲轉 MIDI，處理滑音與顫音）；備案 basic-pitch | 人聲音高連續，通用模型會切成很多碎音 |

技術決定：

- 和 E5 分軌一樣做成**外掛**：`uv pip install --target <引擎資料夾>/midi/site`，沿用 ACE-Step 環境的 PyTorch，第一次使用時安裝；模型權重第一次用到時下載。轉譜在 Python worker（`resources/transcribe_worker.py`），輸出每個 stem 的音符 JSON（秒、音高、力度、pitch bend），**音符整理與寫進混音都在 Rust**，所以同一份轉譜結果可以重新調整而不必再跑模型。
- 拍子：用 E5 的 BPM 與拍點偵測（或 E6b 混音的速度）把秒換成拍；「對齊格線」強度可調（0 = 保留原始時間）。
- 顯示的是量測值，不是主觀評語：每軌列出音符數、音域、最大同時發音數，以及「重新合成 vs 原 stem」的 chroma 相關係數，讓使用者自己判斷哪一軌轉得好。
- 顯卡：轉譜和分軌一樣，顯存剩 1.5 GB 以上用 GPU，生成進行中改用 CPU。

步驟（每步一個 branch 與 PR）：

| | 內容 | 驗收 |
|---|---|---|
| E7-0 | 在 MSI 實測：同一首 120 秒曲子的 htdemucs 4 軌與 htdemucs_6s 6 軌，各轉譜器的時間、VRAM、CPU 時間、音符數，並聽重新合成的結果 | 數字寫進這份計畫；決定預設轉譜器 |
| E7a | 端到端：轉譜外掛安裝、worker（basic-pitch 全部 pitched stem ＋ ADTOF 鼓）、「轉成 MIDI」開新混音 | 4 軌 stem 轉成 4 條 MIDI 軌、可在鋼琴捲簾編輯並試聽 |
| E7b | 專門模型：Transkun 鋼琴（SOME 人聲延後，見 E7b 實作）；分軌可選 htdemucs_6s | 每個 stem 可改用哪個轉譜器 |
| E7c | 整理與比較：對齊格線強度、最短音長、力度範圍；每軌量測值；多軌 .mid 匯出（Type 1，每 stem 一軌） | 匯出的 .mid 在其他 DAW 開起來軌道、樂器、速度正確 |
| E7d | （E6g 之後）細分軌接上轉譜；同一 stem 可比較多個轉譜器的結果 | 依 E6g 進度再定 |

## E7-0 實測（2026-12，MSI RTX 3050 4 GB）

120 秒的器樂曲（沒有人聲、鼓很少），獨立的測試環境，GPU 數字是暖機後：

- 分軌：htdemucs 17.5 秒、htdemucs_6s 17.5 秒，顯存多用約 0.9／1.0 GB。
- basic-pitch：每軌 GPU 8.5–9.0 秒（推論 3.5–3.8 秒，其餘是載入 torch）、CPU 約 11.5 秒，顯存約 1.0 GB（含 CUDA context）；GPU 與 CPU 的結果完全相同。
- ADTOF：GPU 9.0 秒（第一次 27 秒，cuDNN 暖機）、CPU 12.6 秒，顯存約 0.4 GB。
- Transkun（6 軌的鋼琴）：GPU 25.6 秒、CPU 92.9 秒，顯存約 1.2 GB；同一軌的 chroma 相關係數 0.52，basic-pitch 0.69（這首沒有標準答案，r 只代表和音訊的一致程度）。
- SOME：載入約 7.5 秒、推論 2.2 秒；這首沒有人聲，0 個音符，尚未真正測到。
- 問題：basic-pitch 在幾乎無聲的分軌也會寫出音符（-58 dBFS 的人聲軌 192 個），所以轉譜前要有音量閘門；`basic-pitch-torch` 不在 PyPI、要改一行才能配新版 scipy，`uv pip install git+…` 在測試機上會被 git 的 safe.directory 擋下。

## E7a 實作（2026-12）

- **外掛**：只裝 `nnAudio==0.3.3`（約 0.2 MB，`--no-deps`，只用到 ACE-Step 環境已有的 torch、numpy、scipy）。basic-pitch 與 ADTOF 的程式放在 app 裡（`resources/transcribe/`，註明出處：basic-pitch 的常數與音符解碼是 Spotify 的 Apache-2.0 程式，經 basic-pitch-torch 移植；ADTOF 來自 ADTOF-pytorch），把 librosa、pretty_midi、mir_eval、resampy 換成 numpy／scipy，所以不用 git、不用額外套件。權重第一次使用時從固定 commit 的 GitHub 網址下載到 `<引擎>/midi/models/`，下載後檢查 SHA-256（basic-pitch 75 KB、ADTOF 3.6 MB）。ADTOF 的 STFT 改寫後和 librosa 版的最大相對誤差 2e-7。
- **流程**（`src-tauri/src/studio/transcribe.rs`、`resources/transcribe_worker.py`）：在分軌產生的作品上按「轉成 MIDI」。Rust 先量每軌音量（每 0.4 秒 RMS 的第 95 百分位），低於 -45 dBFS 的不轉；鼓給 ADTOF（5 類 → GM 鼓 35／38／47／42／49，力度取自模型輸出），其他給 basic-pitch（貝斯限 38–400 Hz）。worker 寫 `<作品>/midi/<分軌>.json`（秒），Rust 用分軌來源偵測到的 BPM 與第一拍換成拍子（偵測不到用生成設定的 BPM，再不行 120），同一個鍵重疊時把前一個截短，鼓一律 1/4 拍長，最多 8192 個音符（多的保留力度大的），再存成新混音：每軌一條 MIDI 軌，後面接原音的靜音軌（最多 8 軌）。結果與量測值另存 `<作品>/midi/transcription.json`。
- **介面**：編輯器的「轉成 MIDI」區塊（分軌作品才有按鈕），顯示每軌音量、轉譜器、音符數、音域、最多同時發音數，以及因音量過低略過的分軌。
- **MSI 實測**（E7-0 的 120 秒曲子，鼓＋貝斯＋其他三軌，worker 單獨執行）：第一次（含下載權重）GPU 10.2 秒；之後 GPU 6.8 秒、顯存多用約 0.45 GB（含 CUDA context）；CPU 19.6 秒。GPU 與 CPU 的音高與時間完全相同（貝斯、其他各有一個力度差 1）。貝斯限頻後 116 個音符（E7-0 不限頻 124 個），音域 MIDI 29–64。另外三首生成曲的鼓軌：rpg-battle（鼓軌 -22.5 dBFS）大鼓 91、小鼓 9、筒鼓 1、腳踏鈸 99、銅鈸 0；war（-31.8 dBFS）大鼓 4、腳踏鈸 3；第三首鼓軌 -54.2 dBFS，0 個（會被音量閘門略過）。三首都沒有偵測到銅鈸，準確度還沒有對照聽過。

## E7b 實作（2026-12）

- **6 軌分軌**：分軌模型多了 `htdemucs_6s`（鼓、貝斯、其他、人聲、吉他、鋼琴；MSI 120 秒 GPU 17.5 秒，和 4 軌一樣），版本順序照這個排；「用分軌開新混音」會開 6 軌。
- **Transkun（鋼琴）**：外掛改成裝 `nnAudio==0.3.3`、`transkun==2.0.1`（MIT，含 56 MB 權重）、`moduleconf==0.1.4`，一樣 `--no-deps`。Transkun 的模組在載入時會 import pretty_midi 與 mir_eval（只用在寫 MIDI 與評分），ACE-Step 環境沒有時 worker 放空模組代替，不另外安裝。輸入是 44.1 kHz 立體聲，延音踏板事件丟掉，力度用模型輸出的。
- **每軌選轉譜器**：鼓一律 ADTOF；鋼琴預設 Transkun（有裝時），其他預設 basic-pitch；介面可逐軌在 basic-pitch 與 Transkun 間切換。E7a 裝的外掛沒有 Transkun，介面提示重新安裝。
- **人聲（SOME）延後**：SOME 的推論相依 librosa<0.10、fairseq、lightning 等，checkpoint 436 MB，而 Nusic Studio 以器樂為主、E7-0 也還沒測到真的人聲，所以人聲先用 basic-pitch。之後有人聲需求再評估。

## E7c 實作（2026-12）

- **對齊格線與重建**：轉譜前可選對齊強度（不對齊／一半／完全）與格線（1、1/2、1/4、1/8、1/3 拍）。每次轉譜把執行紀錄（速度、各軌音量、略過的分軌、音符檔）存在 `<作品>/midi/transcription.json`，之後改設定按「用這個設定重建混音」，Rust 直接讀上次的音符另開一個混音，不重跑模型（指令 `transcribe_rebuild`；`transcribe_last` 讓編輯器隨時顯示上次的量測值）。
- **chroma 相關係數**：每個非鼓的軌，把音符換成每 0.085 秒的 12 音級能量（響著的音符加上力度），和分軌音訊的 chroma（65 Hz–2.1 kHz，每格正規化）做皮爾森相關，只算分軌有聲音的時間（`musical::chroma_frames`、`transcribe::chroma_r`）。它代表和音訊的一致程度，泛音與漏音也算進去，不是轉譜正確率；介面的欄位說明照這樣寫。測試：C4→E4 的音訊，對的音符 r > 0.8，前後對調或錯音 < 0.2。
- **多軌 .mid 匯出**：混音的匯出區多了「匯出所有 MIDI 軌」，寫成 Type 1 Standard MIDI File（480 PPQ）：第一軌是速度與拍號，之後每條 MIDI 軌一軌，軌名就是混音的軌道名稱；鼓在第 10 頻道，其他依序用 1–16 頻道（跳過 10），各帶 Program Change（`midi::export_tracks`、指令 `midi_export_mix`）。本 app 的匯入可讀回同樣的聲部。
