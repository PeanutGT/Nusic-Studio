# 創作計畫（G 生成進製作、H 新手輔助）

## 定位

Nusic Studio 是**音樂編輯製作程式**，AI 生成是其中一項工具，不是全部。完成後，使用者可以：

- **不太懂音樂的人**：用文字描述或範本起頭，app 生成、分軌、開好混音，再一步步引導修改，不必先懂樂理或混音。
- **懂音樂的人**：從自己寫的譜、MIDI、錄音或單一樂器開始，讓 AI 補伴奏、加一條樂器、照譜演奏，其餘照一般 DAW 的方式編曲、混音、母帶、匯出。

前面的里程碑已經做出製作的骨架：A 系列（app 本體）、E1–E5（聽、剪、母帶、多軌、EQ、自動化）、E6（頻譜、節拍格線、效果、MIDI 軌、錄音、VST3／CLAP）、E7（音訊轉 MIDI）。這份計畫補上兩件事：

1. **G 系列：把生成放進製作流程。** 生成不再只是「一句話出一首完整的曲子」，而是能對一條軌、一段譜、一個樂器下指令。
2. **H 系列：新手輔助。** 用範本、和弦軌、音階輔助與量測建議，讓不懂的人也能完成作品；懂的人可以關掉。

技術決定沿用 E 系列：Rust 是唯一的渲染者、非破壞編輯、原作品不動（AI 結果都是新作品或新軌）、顯卡留給 ACE-Step（4 GB）。UI 只寫量測值，不寫主觀評語。

## ACE-Step 1.5 能做什麼（決定 G 系列做法的事實）

- 原理：語言模型（LM）讀風格標籤與歌詞，規劃結構與粗略音訊代碼；擴散模型（DiT）在壓縮過的音訊潛空間去噪，最後由 VAE 解碼成波形。它學的是聲音，不是音符，所以**不能直接吃 MIDI 或樂譜**，也沒有內部樂譜可改。
- 任務類型與模型（ACE-Step 1.5 模型卡）：

  | 任務 | 做什麼 | turbo（8 步） | sft（50 步） | base（50 步、CFG） |
  |---|---|---|---|---|
  | text2music | 文字生成整首 | ✓ | ✓ | ✓ |
  | cover | 依來源音訊的旋律與結構重新演奏成新風格，`audio_cover_strength` 控制保留多少 | ✓ | ✓ | ✓ |
  | repaint | 重畫一段 | ✓ | ✓ | ✓ |
  | lego | 在既有音訊上**加一條指定樂器的軌** | – | – | ✓ |
  | extract | 從混音**抽出指定樂器** | – | – | ✓ |
  | complete | 給一條（或幾條）軌，**補完其他伴奏** | – | – | ✓ |

  lego／extract 的樂器類別：woodwinds、brass、fx、synth、strings、percussion、keyboard、guitar、bass、drums、backing_vocals、vocals。

- 目前 app 只用 turbo（E5 已接 cover 與 repaint）。lego／extract／complete 需要另外下載 base 模型。
- 只用標籤（例如 `solo piano, piano only`）在 turbo 上也能生出接近單一樂器的曲子，但偶爾會混進別的聲部。

## 里程碑

依相依性排序，每項一個 branch 與 PR，驗收照 README 的 🚧／🛠／✅。G1 不需要 base 模型，可以在 G0 實測前先做。

### G0：base 模型實測（spike）
- 內容：在 MSI（RTX 3050 4 GB）用同一首 120 秒曲子跑 base 模型的 lego、extract、complete，以及 turbo 的「單一樂器標籤」生成。
- VERIFY FIRST：base 模型下載大小、能否在 4 GB 上跑（int8、DiT 卸載）、每種任務的時間與 VRAM 峰值；turbo 單一樂器標籤的漏音比例（用 E5 分軌量非目標軌的能量占比）。
- 決定規則：base 單次任務（120 秒）≤ 5 分鐘且不 OOM → G2–G4 照計畫做；超過 → G2–G4 標成「實驗性」，app 顯示預估時間，並把 turbo 標籤加分軌過濾當預設做法。
- 驗收：數字寫進本文件「G0 實測」，並附可試聽的結果檔。

### G1：照譜演奏（MIDI → AI 演奏）
- 內容：混音裡的 MIDI 軌（E6d 鋼琴捲簾畫的、匯入的 .mid、E7 轉出來的）可以「用 AI 演奏」：Rust 先用 SoundFont 合成成音訊，再送 cover，加上使用者的風格描述與保留強度；一次可出 2–3 個不同強度的版本。結果是新作品，自動放進同一個混音的新軌，與 MIDI 軌從 0 秒對齊，MIDI 軌保留可再改。
- 量測：每個版本顯示和原 MIDI 合成結果的 chroma 相關係數（沿用 E7c）、BPM 與調性偵測結果，讓使用者看出「多照譜」。
- 需要：E6d、E7c（chroma）。turbo 即可，不需要 base。
- 限制（寫進 UI 說明）：cover 會保留旋律與結構，但不保證逐音正確；要逐音照譜就直接用 MIDI 軌加 SoundFont 或 E6f 樂器外掛。
- 驗收：用一段 8 小節鋼琴捲簾旋律，三個強度都產生新軌、時間對齊（起點誤差 ≤ 1 拍）、量測值顯示；原 MIDI 與原作品不動。
- 實作（2026-12-12）：混音選 MIDI 軌 → 鋼琴捲簾下方「用 AI 演奏」。照譜程度可選 1–3 個（0.2–0.9），每個是一個 cover 工作（turbo、LM 關閉，沿用 E5）；SoundFont 合成不含該軌的效果與外掛，長度 4–600 秒。排隊中的工作記在混音的 `pending`，完成後（混音開著時每 3 秒檢查；關掉或重開 app 後打開混音時補上）成為新軌、從 0 秒開始；混音滿 8 軌時結果只留在作品庫。量測寫在新作品資料夾的 `perform.json`：chroma r（扣除起點差後）、起點差（秒與拍，±2 秒內找響度包絡最吻合的位移）、偵測 BPM 與調性，並列 MIDI 合成結果的 BPM 與調性。

### G2：加一條樂器（lego）
- 內容：在混音或編輯器選一個作品（或整個混音），選樂器類別與描述，生成一條**只有那個樂器**、跟原曲對齊的新軌。例：已有鼓和貝斯，加一條 strings。
- turbo 備案（G0 若判 base 太慢）：用單一樂器標籤生成整首，再自動跑分軌只留目標軌，並顯示漏音比例。
- 需要：G0、base 模型（第一次使用時下載，像 E5 分軌一樣做成選用元件）。
- 驗收：在一首 120 秒的鼓＋貝斯上加 strings，新軌長度與原曲相同、拍子對齊（偵測 BPM 相差 ≤ 1）、分軌量測顯示非 strings 能量占比。
- 實作（2026-12，實驗性，待 G0）：
  - 入口：混音的「加一條樂器（實驗性）」面板（來源＝整個混音，或任一有內容的軌；兩者都從 0 秒算、整個混音長度，可聽到的軌相加、含各軌 EQ／效果，不含母帶），以及編輯器的同名區塊（來源＝目前版本；會建立新混音，第 1 軌是該版本、待生成的樂器記在 `pending`，到混音分頁打開時放入）。編輯器的版本有編輯清單時不能用（混音軌播放的是未編輯的版本，結果會對不齊）。選樂器類別（12 類）、描述（可留白）、做法；送出前顯示預估時間。結果是新作品，原作品與原本的軌不動。
  - 兩種做法，使用者選，**預設 turbo＋分軌過濾**（G0 未做，見決策紀錄）：
    - `lego（base 模型）`：spec 的 `task` 是 `{type: "lego", track, instruction}`，`engine_params` 指定 `dit_model: acestep-v15-base`、50 步、`guidance_scale` 7.0；worker 設 `task_type="lego"`、`src_audio`、`instruction`、`repainting_start=0`、`repainting_end=-1`（ACE-Step 文件的 lego 範例），長度跟來源。
    - `turbo＋分軌過濾`：turbo（層級的模型）以來源做 cover（`audio_cover_strength` 0.3／0.5／0.7 可選，預設 0.5），caption 前面加該類別的單一樂器標籤（例：strings → `strings only, string section, violin, viola, cello`）。完成後由混音的 `pending` 檢查自動用 E5 分軌（strings、woodwinds、brass、synth、fx 在 htdemucs 的 other；drums／percussion → drums；bass → bass；vocals／backing_vocals → vocals；guitar、keyboard 用 htdemucs_6s 的 guitar、piano），分軌作品的目標分軌成為新軌；生成佔用 GPU 時分軌用 CPU（E5 規則）。需要先裝分軌外掛。
  - 放進混音：沿用 G1 的 `Mix.pending`（`perform.rs` 的 `Pending` 多一個選用欄位 `add: {instrument, method}`，舊混音檔照常讀入、G1 的項目寫法不變）。`perform_settle` 每 3 秒（混音開著時）檢查：lego 完成即放；turbo 的 cover 完成後先找它的分軌作品（`spec.task.type == "stems"`、來源是該 cover、模型相符），沒有就啟動分軌，分軌失敗或被取消則移除並顯示原因。混音滿 8 軌時結果只留在作品庫。
  - 量測（Rust `studio/addtrack.rs`，寫進放入的作品資料夾的 `addtrack.json`，混音面板列表顯示）：新軌與來源的偵測 BPM 與差值（驗收 ≤ 1，標示符合／不符合）、長度差（新軌 − 來源，±0.1 秒內算相同）、起點差（沿用 G1 的響度包絡對齊，±2 秒）、turbo 做法另有漏音比例＝分軌結果中非目標分軌的能量占全部分軌的比例，以及每個分軌的能量占比。
  - base 模型（`studio/basemodel.rs`，G3／G4 共用）：選用元件，第一次選 lego 時在面板下載，顯示大小（4.79 GB）與磁碟剩餘空間，可暫停、續傳（每個檔案的 `.part` 用 HTTP Range 接著下載，沿用安裝精靈的下載器）。檔案先下載到 `<checkpoints>/.acestep-v15-base.download/`（點開頭的資料夾，ACE-Step 與 worker 不會把它當成已安裝的模型），大小逐檔核對後整個改名成 `acestep-v15-base`；若已有不完整的同名資料夾（例如 ACE-Step 自己的下載器中斷），先改名移到旁邊保留，不刪。下載來源是 Hugging Face 固定版本 `e432212f`，設了 `HF_ENDPOINT` 時改用該鏡像。同一個模組提供 12 個類別、三個 base 任務的 instruction 字串、`engine_params` 與時間估計。
  - worker（`resources/ace_worker.py`）：lego／extract／complete 和 repaint／cover 走同一條路（`task_type`、`src_audio`、`instruction`），instruction 優先用 ACE-Step handler 的 `generate_instruction(task_type, track_name, complete_track_classes)`，其次用 app 傳來的字串（與 ACE-Step 常數相同）。這三種任務：模型不是 base（名稱以 `-base` 結尾）或沒安裝就直接報錯，不會退回 turbo；LM 關閉；lego／extract 長度跟來源，complete 保留要求的長度（ACE-Step `inference.py` 只鎖前四種）。非 turbo 模型的逾時預算乘 2（CFG 每步兩次前向）。
  - 預估時間（未實測，G0 之後換成實測值）：lego＝90 秒（載入 4.8 GB 權重、與 turbo 互換、DiT 卸載）＋ turbo 實測的每音訊秒每步 5.5/(120×8) 秒 ×2（CFG）×50 步 ×長度 ＋ 0.1×長度（VAE）；120 秒約 2 分 51 秒。turbo＋分軌＝45 秒 ＋ turbo 生成 ＋ 0.1×長度 ＋ htdemucs CPU 實測 52.7 秒/120 秒；120 秒約 1 分 55 秒。
  - 查證過的 ACE-Step 1.5 介面（2026-12-12，對照 setup 固定的 commit `ca1e85fe` 與目前 main，兩者相同）：
    - `acestep/constants.py` `TASK_INSTRUCTIONS`：lego `"Generate the {TRACK_NAME} track based on the audio context:"`、extract `"Extract the {TRACK_NAME} track from the audio:"`、complete `"Complete the input track with {TRACK_CLASSES}:"`（另有 `*_default` 無類別版本）；`TRACK_NAMES` 就是上面 12 類。
    - `acestep/core/generation/handler/task_utils.py` `generate_instruction`：`TRACK_NAME` 填 `track_name.upper()`；complete 把類別轉大寫、用 `" | "` 連接。`determine_task_type` 把 lego 當成可用 repainting 的任務；`conditioning_masks.py` 對 lego 不把重畫範圍換成靜音（保留來源當上下文）。
    - `acestep/inference.py`：`GenerationParams.task_type` 可為 text2music／cover／repaint／lego／extract／complete；`DIRECT_CONDITIONING_TASKS` 含這六種中除 text2music 外的全部，LM 一律跳過；cover／repaint／lego／extract 的長度鎖定為來源長度。
    - `acestep/model_downloader.py`：`SUBMODEL_REGISTRY["acestep-v15-base"] = "ACE-Step/acestep-v15-base"`；handler 的 `initialize_service(config_path=...)` 載入 `<checkpoints>/<config_path>`（`init_service_orchestrator.py`），沒有時會自己呼叫 `snapshot_download`——app 先自己下載，所以不會在生成時才默默下載 4.8 GB。
    - docs/en/INFERENCE.md「4. Lego (Base Model Only)」：`task_type="lego"`、`src_audio`、`instruction="Generate the guitar track based on the audio context:"`、`caption`、`repainting_start=0.0`、`repainting_end=-1`；base 模型建議 32–64 步、`guidance_scale` 7–9。
    - Hugging Face `ACE-Step/acestep-v15-base`（revision `e432212fec32`，2026-02-06）：`model.safetensors` 4,787,825,604 bytes，與 turbo 的權重檔同大小；另有 config、模型程式碼、`silence_latent.pt`，共 4,791,790,888 bytes。
  - 測試（`cargo test`）：instruction 與 ACE-Step 一致（大寫、` | `）、固定版本的網址與總大小、下載經暫存資料夾、中斷後從 `.part` 續傳、大小不符重下、舊資料夾移開保留；兩種做法的 spec（base 模型參數、instruction、單一樂器標籤、BPM／調性／拍號）、經過 E5 的來源處理後 worker 收到 track 與 instruction；請求檢查（類別、空軌、滿 8 軌含 pending、編輯清單、混音與作品擇一）；`Pending` 舊檔讀入與新欄位來回；turbo cover 完成後的每種分軌狀態（未裝、忙碌、失敗、取消、完成、缺分軌）；依來源與模型找分軌作品；漏音比例與能量占比；用節拍點擊音量測 BPM 差、長度差。worker 的 lego／complete／extract 參數與 base 模型檢查以臨時 stub 手動跑過（未加入 CI）。
  - 限制：GPU 上的 lego 時間、顯存、是否 OOM、輸出是否真的只有該樂器都還沒量（G0）；turbo 標籤只是要求，cover 仍可能帶進來源的其他樂器，所以才分軌並列出漏音比例；分軌只能把樂器分到 demucs 的 4／6 類，strings、woodwinds、brass、synth、fx 都在「其他」，同一類裡別的樂器不會被濾掉；BPM 偵測對沒有明顯起音的弦樂、pad 可能偏差（量測值照實列出）；放入新軌只在混音開著時進行。

### G3：補完伴奏（complete）
- 內容：從使用者自己的素材開始：E6e 錄的一條吉他、G1 的旋律、或一條 MIDI 合成的軌，選要補的樂器與風格，生成完整伴奏，結果是新作品並分軌放進混音。
- 需要：G0、base 模型、E5 分軌。
- 驗收：用一條 60 秒錄音或 MIDI 旋律補出伴奏，原軌在混音中不被改動，新伴奏與原軌的偵測 BPM 相差 ≤ 1。
- 實作（2026-12，實驗性，待 G0）：
  - 入口：混音的「補完伴奏（實驗性）」面板，來源＝任一有內容的軌（E6e 錄音、G1 結果、一般音訊軌；MIDI 軌用它的 SoundFont 合成，沿用 G1／G2 的 `render_track`），或整個混音；以及編輯器的同名區塊（來源＝目前版本，建立新混音，第 1 軌是該版本，規則與 G2 相同：有編輯清單時不能用）。來源的算法、檢查（空軌、滿 8 軌含 pending）與編輯器建新混音都和 G2 共用（`addtrack::check_source`、`lib.rs` 的 `gen_source`／`mix_for_take`）。
  - 選項：要補的樂器（12 類可複選，至少 1 類，依 ACE-Step `TRACK_NAMES` 的順序寫進指令）、風格描述（可留白）、做法；送出前顯示預估時間（生成＋分軌）、會用哪個 demucs 模型、哪些分軌會放進混音，混音空位不夠放所有分軌時先提醒。
  - 兩種做法，使用者選，**預設 turbo cover**（G0 未做，與 G2 同一條規則）：
    - `complete（base 模型）`：spec 的 `task` 是 `{type: "complete", classes, instruction}`，instruction 例 `Complete the input track with KEYBOARD | BASS | DRUMS:`（類別大寫、以 ` | ` 連接，與 ACE-Step `generate_instruction` 相同），`engine_params` 用 base 模型（50 步、CFG 7.0）。worker 走 G2 已做好的 complete 路徑：complete 保留要求的長度，app 送來源的長度。
    - `turbo cover`：turbo 以來源做 cover（`audio_cover_strength` 0.3／0.5／0.7，預設 0.5），caption＝`full band accompaniment, <所選類別>, <描述>`。**cover 是把來源整首重新演奏**（保留旋律與結構），不是在來源上只加伴奏，UI 說明照寫；放進混音的只有所選類別的分軌，來源軌照常播放。
  - 分軌放進混音（沿用 G1／G2 的 `Mix.pending` 與 `perform_settle`；`Pending` 多一個選用欄位 `accomp: {classes, method}`，舊檔照常讀入）：生成完成後，若混音還放得下所選類別的分軌數，就用 E5 分軌（所選類別含吉他或鍵盤時用 htdemucs_6s，否則 htdemucs；類別對應分軌沿用 G2 的 `target_stem`），分軌作品中所選類別的分軌各成一條新軌（`AI 伴奏・鼓` 等），從 0 秒開始。放不下時不分軌，整段伴奏放成 1 軌並在混音提示；混音已滿 8 軌時結果只留在作品庫。能量占比低於 1% 的分軌不放（全部都低於時照放），提示列出。`perform::settle` 的狀態函式現在會被告知還剩幾軌空位，`Settled` 多 `more`（第 2 條起的分軌）、`full_only`、`accomp_measures`。分軌失敗或被取消時移除 pending 並顯示原因，伴奏留在作品庫。
  - 量測（Rust `studio/accomp.rs`，寫進伴奏作品資料夾的 `accomp.json`，混音面板依伴奏分組列出）：整段伴奏與來源的偵測 BPM 與差值（驗收 ≤ 1，標示符合／不符合）、長度差（±0.1 秒內算相同）、起點差（響度包絡，±2 秒），以及各分軌能量占比、放入與略過的分軌。BPM／長度／起點的比較抽成 `addtrack::compare`，G2 與 G3 共用。
  - 預估時間（未實測）：complete＝base 模型估計（見 G2）＋ htdemucs CPU 52.7 秒/120 秒；120 秒約 3 分 43 秒。turbo cover＝G2 的 turbo＋分軌估計，120 秒約 1 分 55 秒。6 軌模型沒量過，暫用同一個數字。
  - 測試（`cargo test`）：類別檢查（空、重複、未知）與排序、complete 的 spec（base 參數、classes、instruction）、turbo 的 caption 與 cover 參數、含和聲時不是純器樂、經 E5 來源處理後 worker 收到 classes 與 instruction；類別 → demucs 模型與分軌、從分軌作品挑要放的分軌（4 軌作品沒有吉他）；略過安靜分軌；`Pending` 新欄位與舊檔；settle 一次放多條分軌軌、從 0 秒、空位不夠改放整段、狀態函式被告知剩餘空位、沒空位只留作品庫；量測（同 BPM 點擊聲符合、不同 BPM 不符合、長度差、報告 JSON 與 G2 同形）。worker 的 complete 參數與 base 檢查以臨時 stub 手動跑過（未加入 CI）。
  - 限制：GPU 上 complete 的時間、顯存、是否 OOM、伴奏是否真的跟著來源都還沒量（G0）。ACE-Step complete 的輸出是否包含來源本身的聲部未查證；若包含，來源樂器所在的分軌不會放進混音（只放所選類別），但所選類別與來源同在一個分軌時（例：來源是鋼琴、又選了鍵盤）會一起放進來。分軌只有 demucs 的 4／6 類，弦樂、木管、銅管、合成器、音效都在「其他」，所以選了其中幾類也只會得到一條「其他」軌。turbo cover 的伴奏是整首重新演奏的結果，鼓、貝斯以外的分軌可能含重新生成的主旋律。BPM 偵測對沒有明顯起音的素材可能偏差（量測值照實列出）。放入新軌只在混音開著時進行。

### G4：AI 抽軌（extract，併入 E6g 細分軌）
- 內容：E6g 細分軌的實驗層：demucs／RoFormer 分不出來的類別（strings、brass、woodwinds、synth）改用 base 的 extract，一次抽一類；殘差軌讓所有軌加總等於原混音。
- 需要：G0、E6g。
- 驗收：依 E6g 的比較格式（每軌量測值、可在多個模型結果間挑選）列出 extract 的結果。
- G4 實作（2026-12，實驗性，待 G0）：
  - 入口：E6g 細分軌的模型清單裡的「AI 抽軌：弦樂／銅管／木管／合成器（實驗性）」，輸入選某個 run 的「其他」分軌或原混音。一次一類，每類是一次 run、一個生成佇列工作；想抽多類就加多個 run。這四類是 demucs 與 RoFormer 分不出來的（都在「其他」裡）；鼓、貝斯、人聲、吉他、鋼琴用判別式模型，不提供 extract。
  - 工作（`studio/finesep.rs` 的 `extract_spec`）：spec 的 `task` 是 `{type: "extract", track, instruction, source, src_file}`，instruction 用 G2 的 `basemodel::instruction("extract", [類別])`（例 `Extract the STRINGS track from the audio:`，與 ACE-Step `generate_instruction` 相同），`engine_params` 用 G2 共用的 base 模型參數（`acestep-v15-base`、50 步、CFG 7.0）。worker 的 extract 路徑 G2 已做好（長度跟來源、LM 關閉、不是 base 模型就報錯不退回 turbo），這次沒有改 worker 的邏輯，只在找不到 base 模型的提示裡加上「細分軌 → AI 抽軌」。來源音訊（混音或該分軌）經 `aiedit::write_source` 寫成 24-bit WAV，和 G2 一樣在開工時變成新作品的 `source.wav`。
  - 結果：佇列完成後產生一個一般作品（作品庫可查）；打開細分軌工作階段時，Rust 把它的第 1 個版本補齊／截到混音長度、寫進工作階段成為「弦樂」等列的一格，算同樣的量測（音量、LUFS、能量占比、和其餘部分的 r）與「未分出 dB」（輸入 − 抽出的部分）。取樣率和工作階段不同時拒絕（避免用錯速度播放）。之後就和其他格子一樣：可單獨聽、可勾選、和其他模型的結果並列比較；建立新作品時殘差軌讓加總等於原混音。
  - 需要先下載 base 模型（4.79 GB，G2 的下載器，在「加一條樂器」面板）；沒下載時按鈕停用並寫出原因。預估時間沿用 G2 的 base 估計（未實測，120 秒約 2 分 51 秒），畫面註明未實測。
  - 測試（`cargo test finesep`）：extract 的 spec（base 模型、instruction）經 E5 來源處理後 worker 收到 `type: extract`、`track: strings`；完成的結果讀進工作階段（列、量測、未分出 dB 在合理範圍）；取樣率不同時拒絕；extract run 可以吃「其他」或混音、不能吃鼓。其餘見 editing-mixing-plan「E6g 實作」。
  - 限制：extract 在 4 GB 上的時間、顯存、是否 OOM、抽出的內容是不是只有該類、和原聲的時間對齊都還沒量（G0）。extract 是生成出來的聲部，不是從混音減出來的，所以不保證與原聲相減後乾淨；殘差軌會吸收差異，r 與能量占比照實顯示。工作階段裡的 extract 結果只在打開工作階段時讀入。

### G5：寫譜輸入
- 內容：在鋼琴捲簾之外，讓會看譜的人用習慣的方式輸入：匯入 MusicXML（MuseScore 等記譜軟體可匯出）成 MIDI 軌；鋼琴捲簾旁加唯讀五線譜檢視；逐音輸入（鍵盤或 MIDI 鍵盤輸入音高、數字鍵選時值）。
- 需要：E6d。之後 G1 就能「寫譜 → AI 演奏」。
- 不做：完整記譜排版（印譜）。要印譜就匯出 MusicXML／.mid 到記譜軟體。
- 驗收：一份含兩聲部、轉調與三連音的 MusicXML 匯入後，音高、時值、速度與拍號正確（和原檔逐音比對）。

### H1：新手模式與專業模式
- 內容：設定裡切換。新手模式隱藏進階參數、效果細節與外掛，按鈕用「做什麼」命名（例：「加一條弦樂」），每個步驟有一句說明；專業模式顯示全部。切換不改變任何專案資料。
- 驗收：同一個專案在兩種模式下開啟，匯出逐樣本相同。
- 實作（2026-12）：
  - 切換：「設定 → 介面模式」兩張選項卡（新手模式／專業模式），第一次啟動的安裝精靈最上面也有同一組選項。模式存在這台電腦的 localStorage（`nusic.uiMode`，和編輯器的波形／頻譜圖選擇一樣），不寫進設定檔、混音檔、編輯清單或作品資料夾。
  - 預設：還沒存過模式時，引擎已設定好或之前略過安裝精靈（＝已經在用的安裝）用**專業模式**，畫面和以前一樣；全新安裝（會出現安裝精靈）用**新手模式**，精靈裡可以直接改。決定後立刻存起來，之後不會自己變。
  - 程式：`src/mode.tsx` 一個 React context：`useMode()` 回傳 `{ mode, pro, setMode }`，`<Pro>` 包住只在專業模式顯示的控制項，`<Explain text>` 是只在新手模式顯示的一句說明，`<ModePicker>` 是設定與精靈共用的選項卡。說明與按鈕文字在 i18n 的 `uiMode`。
  - 新手模式隱藏：
    - 建立：「進階」（品質、BPM、調性、版本數、種子、標題、額外標籤）、「生成參數（這一首）」、右側的模型／步數／CFG／shift／語言模型等數值、等級說明、手動改 caption 的按鈕（caption 標籤與警告照常顯示）。
    - 設定：風格庫編輯、生成參數分層表（含預設與硬體等級表）、「你改過的設定」清單。
    - 編輯器：波形／頻譜圖切換（新手一律顯示波形）、拍點格線與對齊拍點、音量自動化編輯列、外掛（VST3／CLAP）區、效果（壓縮、延遲、殘響）區、EQ 五段細節（保留音色預設與曲線）、一鍵母帶的「進階（Punch）」、AI 重畫／翻奏的保留強度與版本數、分軌的模型與裝置、轉 MIDI 的裝置、量化格線與各軌模型。
    - 混音：軌道的 FX／P／A 按鈕、選取軌的效果與外掛面板、自動化編輯與說明、母帶「進階（Punch）」、錄音延遲補償、照譜演奏的保留強度選擇、加一條樂器與補完伴奏的做法與貼近程度選擇。
  - 新手模式的按鈕用「做什麼」命名（例：「加一條弦樂」「幫這段補上伴奏」「分成鼓、貝斯、其他、人聲」「用 AI 重做選取的段落」「開始生成這首」「匯出成音檔」），建立、作品庫、編輯器各區、混音（軌道、和弦軌、錄音、片段、選取軌、母帶、匯出）各有一句說明。
  - 隱藏 ≠ 關掉：專案裡已經有的效果、外掛、自動化、EQ 細節、Punch 照樣套用；被隱藏但有作用的設定會在旁邊列出（「這裡有在專業模式設定的效果、外掛，仍會套用」），音量自動化曲線照樣畫出來（唯讀）。錄音延遲補償是裝置校正值，新手模式下照樣套用已存的數字。
  - 新工作的預設：新手模式按下送出的新工作（建立頁的生成、AI 重畫／翻奏、分軌、轉 MIDI、加一條樂器、補完伴奏、照譜演奏）一律用被隱藏選項的預設值（建立頁的進階欄位與生成參數都不送、依風格與設定；強度 0.5、1 個版本、htdemucs、自動裝置、不量化、G2 turbo＋分軌過濾、G3 turbo cover、演奏強度 0.3／0.5／0.7），而不是之前在專業模式點過的值，畫面看到什麼就送什麼。這只影響「新產生的作品」，不影響既有專案的算繪。
  - 驗收（匯出逐樣本相同）用構造保證：模式只影響 React 畫面；Rust 算繪只讀專案檔案與引擎設定，模式從未進入兩者。`src-tauri/tests/ui_mode.rs`（`cargo test`）檢查：後端（Rust 與 Python worker）沒有任何地方提到模式；儲存鍵只在 `src/mode.tsx`，且該檔不呼叫後端；算繪／匯出／存檔指令（`mix_render`、`mix_export`、`edit_render`、`master_preview`、`mix_save`、`midi_export` 等 15 個）的參數裡沒有模式；用到 `useMode` 的檔案裡，改動專案資料的那一行（`change(`、`commit(`、`track(`、`setClip(`、`onCommit(`、`setTempo(`）都沒有提到模式。故意把 `pro` 放進 `mix_render` 參數或自動化存檔那一行，測試會失敗（已手動確認）。
  - 限制：檢查是文字掃描，模式的名稱（`useMode`、`pro`）改名時要一起改測試；沒有在真機上逐樣本比對兩種模式的匯出檔（依構造不需要，但可在實測時順便比對）。介面模式跟著 Windows 使用者的 WebView 資料，不跟著作品資料夾。

### H2：和弦軌與音階輔助
- 內容：混音加一條和弦軌（和弦名稱對齊小節，可從預設進行挑選，或由 E5 調性偵測＋E7 轉譜建議）；鋼琴捲簾標出調內音、可開「只能畫調內音」；由和弦軌一鍵產生基本伴奏型（柱式、分解、貝斯根音）成 MIDI 軌，再交給 G1 演奏或 SoundFont 合成。
- 需要：E6b、E6d。
- 驗收：選一組四和弦進行，產生的伴奏 MIDI 每個音都屬於對應和弦；匯出 .mid 在其他 DAW 打開和弦標記正確。
- 實作（2026-12）：
  - 資料：混音檔多兩個選用欄位 `key`（"A minor"，與 E5 調性偵測同一種寫法）與 `chords: [{beat, name}]`（拍數從第一小節起，跟 MIDI 音符同一套 E6b 格線，改速度時一起移動）。舊混音檔照常讀入；沒有和弦時不寫這兩個欄位。和弦持續到下一個和弦，最後一個到該小節結束；`N.C.` 表示這裡不彈。
  - 和弦名稱（Rust `studio/chords.rs`，純函式）：根音 C／C#／Db…（也接受 ♯ ♭）＋性質（無、m、7、maj7、m7、dim、dim7、m7b5、aug、sus2、sus4，以及 min、-、M7、Δ7、°、ø、+、sus 等寫法）＋斜線低音。存檔前驗證，無法解析的名稱不能存。
  - 混音時間尺下方一條和弦軌：點空白處（對齊到拍）加和弦、點和弦修改或刪除；編輯框列出該調的調內三和弦與七和弦可直接點。左邊選調性（24 個）。「進行與伴奏」面板：預設進行 I–V–vi–IV、vi–IV–I–V、ii7–V7–Imaj7、I–vi–IV–V、12 小節藍調，用調內和弦換成目前的調（小調時 I–V–vi–IV 變成 i–v–VI–iv，藍調用 i7／iv7 小七、V7 屬七），可選起始小節與重複次數，取代該範圍內的和弦。
  - 建議和弦：每小節的音高分布＝可聽到的音訊軌 chroma（沿用 `musical::chroma_frames`，依目前速度與第一小節起點切小節）＋可聽到的 MIDI 軌（含 E7 轉譜結果）的音符長度×力度，兩者各正規化後相加；和調內 7 個三和弦的音模板算 Pearson r，取最高者，相同的連續小節合併，安靜的小節寫 `N.C.`。混音沒設定調性時，用同一份量測偵測調性（Krumhansl–Kessler，與 E5 相同）。結果先列出（調性與偵測 r、有聲音的小節數、平均 r、每小節和弦），按套用才取代整條和弦軌。
  - 伴奏（純函式，Rust 產生音符）：柱式（密集排列，根音在 F3–E4，每小節重彈，斜線低音放在下方八度內）、分解（根音起往上加高八度根音，八分音符循環）、貝斯根音（C2–B2，每拍一個，有斜線低音時彈它）。結果是新的 MIDI 軌（柱式／分解用鋼琴 GM 0，貝斯用 GM 33），可以在鋼琴捲簾修改、用 SoundFont 播放，或接 G1「用 AI 演奏」。
  - 鋼琴捲簾：混音有調性時，調內音的列與琴鍵以淺色標出（可關），「只能畫調內音」開啟時新畫或拖動的音符移到最近的調內音（同距離往上）。
  - 匯出：單軌與多軌 .mid 都把和弦寫成 SMF marker（FF 06）meta 事件，放在和弦的拍位置（單軌在唯一一軌，多軌在速度軌）。匯入 .mid 時，能解析成和弦名稱的 marker 會放進空的和弦軌。
  - 測試：每種性質與斜線低音的音級、拼法來回、24 個調的預設進行都能解析、三種伴奏型在 3／4／5 拍與不規則和弦長度下每個音都屬於當時的和弦且不超過和弦結束、四和弦進行匯出單軌與多軌 .mid 後 marker 位置與名稱正確並能讀回、正弦波和弦經真實 chroma 的建議結果與調性、舊混音檔讀入。
  - 限制：建議只在調內三和弦中選（不建議七和弦、借用和弦或轉調），每小節最多一個和弦；量測用 65 Hz–2.1 kHz 的 chroma，鼓與噪音會拉低 r。marker 是否顯示取決於對方 DAW（Reaper、Cubase、Logic、Studio One 會讀 SMF marker；Ableton Live 匯入 .mid 不讀 marker）。和弦名稱只用來顯示與產生伴奏，不會改動已有的 MIDI 音符。

### H3：引導式流程（範本專案）
- 內容：從用途開始（遊戲 BGM、影片配樂、讀書背景、歌曲伴奏），一個精靈串起：描述 → 生成 → 挑版本 → 自動分軌 → 開好命名的多軌混音 → 一鍵母帶 → 匯出。每一步都能跳過或回頭改，產生的都是一般作品與混音，之後可以用專業模式繼續編輯。
- 需要：A4 工作流程、E2、E3、E5 分軌。
- 驗收：沒有碰過 app 的人照精靈走完，不需要開設定頁就能匯出一首符合用途響度預設的檔案。
- 實作（2026-12）：
  - 入口：建立頁最上面一張卡片的大按鈕「引導式製作」，新手與專業模式都顯示；流程做到一半離開時按鈕變成「繼續引導式製作（停在「混音」）」。打開後取代建立表單，「回到一般建立」收起（是否打開也記在 localStorage）。
  - 八步：用途 → 描述 → 生成 → 挑版本 → 分軌 → 混音 → 母帶 → 匯出。上方步驟列可以點回任何已經有前提的步驟；每步有一句說明（不分模式都顯示）。純邏輯在 `src/guidedFlow.ts`（步驟、每步需要什麼、選擇改變時清掉依賴它的結果、建立混音、套母帶、響度比對），畫面在 `src/Guided.tsx`，只呼叫既有指令，**後端沒有新增指令或邏輯**。
  - 用途對照（`PURPOSES`）：
    | 用途 | 工作流程（A4） | 母帶響度（E2） | 建議風格（第一個為預設） | 匯出格式 |
    |---|---|---|---|---|
    | 遊戲 BGM | game-bgm | game −16 LUFS | RPG 城鎮、RPG 戰鬥、8-bit 冒險、地下城、輕鬆解謎 | ogg＋wav |
    | 影片配樂 | video-score | video −14 LUFS | 電影感・抒情、簡報・產品、電影感・緊張、史詩預告、木吉他民謠 | wav24＋mp3 |
    | 讀書背景 | focus-session | background −18 LUFS | Lo-fi、專注氛圍、安靜鋼琴、咖啡廳爵士 | mp3 |
    | 歌曲伴奏 | quick | video −14 LUFS | 木吉他民謠、輕電子、合成器浪潮、咖啡廳爵士、Lo-fi | wav24＋mp3 |
    每個用途另可選「自由描述」或任何其他風格。匯出格式沿用工作流程的 export 步驟（quick 是 flac，歌曲伴奏改 wav24＋mp3）。
  - 生成：`enqueue`，帶用途的工作流程、所選風格、描述、長度（空白＝風格預設），固定 2 個版本以便 A／B 比較（硬體等級上限較低時照常被限制）。完成後（即使當時在別的頁面）自動拿到作品並進到「挑版本」。也可以從作品庫選一首現有作品跳過生成。
  - 挑版本：每個版本一張卡，顯示長度與自動品檢項目數；一個播放器 A／B 切換，切換時保留播放位置與播放狀態（`edit_open` 的試聽檔，含已存的編輯清單）。選定的版本用 `annotate_take` 寫進作品的 `picked`，在作品庫也看得到。跳過＝作品原本的 picked 或第一個版本。
  - 分軌：沿用 E5（`stems_status`／`stems_install`／`stems_start`／`stems_cancel`），htdemucs、自動裝置，來源是選定版本套用編輯清單。沒裝外掛時直接在這一步安裝。作品庫裡已經有同一作品同一版本的分軌時可以直接用。跳過＝整首放成一軌。
  - 混音：進到這一步時用 `mix_save` 建一個新混音，名稱「作品名（用途）」，每個分軌一條軌，軌名照分軌的 `stem` 欄位（鼓／貝斯／其他／人聲，6 軌模型另有吉他／鋼琴），每軌從 0 秒放整段；跳過分軌時只有一條「整首」。這一步可以調每軌音量（−24～+6 dB）與靜音、按「試聽」（`mix_render`，顯示整合響度與真峰值）。每次進來都從磁碟重新讀混音，所以在混音頁改過的內容會保留。
  - 母帶：把混音的 `master` 設成用途的響度預設，風格 Punch（預設）或 Natural；試聽時顯示量到的響度與目標差多少 LU。跳過＝`master` 清空（匯出的響度就是混音本身，畫面會註明）。
  - 匯出：`mix_export`，格式照用途，不另匯出各軌；結果列出檔名、資料夾、匯出檔重新量測的整合響度與真峰值，以及和目標的差（±1 LU 內／超出）。之後可以「到混音頁繼續編輯」（混音頁新增選用的 `focus`，直接打開這個混音）或「在作品庫打開這首」。
  - 進度：`localStorage` 的 `nusic.guided` 存步驟、用途、描述、生成工作 id、作品 id、版本、分軌作品 id、混音 id、母帶選擇與匯出結果；是畫面輔助，不是專案資料。讀回時若停的那一步缺前提（例如資料不完整）就回到第一步；作品被移到垃圾桶或混音被刪掉時，該步顯示訊息並可重新建立。回頭改前面的選擇（換用途以外）會清掉依賴它的後續 id，舊的作品與混音留在作品庫與混音頁，不會刪除。
  - 測試：`src-tauri/tests/guided_flow.rs`（cargo test）讀 `src/guidedFlow.ts` 的用途表，檢查工作流程、風格、響度預設都存在於 `resources/defaults`、預設 LUFS 是影片 −14、遊戲 −16、背景 −18、匯出格式合法且與工作流程一致；再用 golden 音檔照精靈的做法建 4 條命名分軌的混音，對每個用途套母帶後 `mix::export`，匯出檔重新量測的整合響度都在目標 ±0.5 LU、真峰值不超過上限；跳過母帶時匯出的是原本的加總。前端狀態邏輯沒有 TS 測試工具（沒有新增），保持小而型別化；另在本機用 headless Chrome＋假 `invoke` 逐步截圖確認每一步畫面。
  - 限制：工作流程的後製步驟（遊戲 BGM 的無縫循環、影片配樂的剪到精確長度、讀書背景的長淡入淡出）只套在作品庫的「匯出」，引導流程匯出的是混音（E3 不套這些步驟）；要可循環的遊戲檔請在作品庫匯出那個版本，或在混音頁自己加淡入淡出。歌曲伴奏是器樂（ACE-Step 生成），人聲分軌多半很小聲。生成與分軌要真機（GPU）才能走完，本機只驗證了指令串接以外的部分。

### H4：混音量測建議
- 內容：混音時顯示每軌的響度、頻段能量重疊（兩軌在同一頻段都很強）、母帶後的真峰值與品檢；依量測給可一鍵套用的建議（例：「鼓與貝斯在 60–120 Hz 能量重疊 x dB，可對貝斯套『切除超低頻』」），套用就是一般的 EQ／音量修改，可復原。
- 需要：E3、E4、E2。
- 驗收：每則建議都附量測值；套用後重新量測，數字往建議方向改變。

## 建議順序

先把進行中的收尾：E5 實測、E6、E7 驗收。之後：

1. **G0**（實測，可與其他項並行）
2. **G1** 照譜演奏（不需要 base，直接回答「寫譜讓 AI 演奏」）
3. **H2** 和弦軌與音階輔助（讓 G1 有東西可彈，也照顧新手）
4. **G2** 加一條樂器 → **G3** 補完伴奏（依 G0 結果）
5. **H1** 新手／專業模式、**H3** 引導式流程
6. **E6g** 細分軌（含 **G4** extract）→ **E7d**
7. **H4** 混音量測建議、**G5** 寫譜輸入

## 決策紀錄

- 2026-12-12 定位改為「音樂編輯製作程式，生成是其中一項工具」，同時照顧新手與懂音樂的人（Peanut）。
- 2026-12-12 「寫譜讓 AI 演奏」走 MIDI 合成 → cover（G1）；不等於逐音照譜，逐音照譜用 MIDI 軌＋SoundFont 或外掛。
- 2026-12-12 E5–E7 收尾後先做 G1 照譜演奏，G0 實測並行（Peanut）。
- 2026-12-12 G1 的 chroma r 先用量到的起點差對齊再算，起點差另外顯示，避免同一個偏移同時拉低兩個數字。
- 2026-12-12 單一樂器生成優先用 ACE-Step 的 lego（base 模型）；turbo 標籤＋分軌過濾當備案，依 G0 實測決定預設。
- 2026-12-12 H2 和弦軌存在混音檔（`key`、`chords`，以拍為單位），不另開一種軌道；解析、預設進行、建議與伴奏全在 Rust（前端只排版，名稱用 `chord_check` 驗證），避免兩份樂理程式碼。
- 2026-12-12 H2 和弦標記用 SMF marker（FF 06），不另寫 text 事件，避免在讀兩種事件的 DAW 出現兩次；多軌檔放在速度軌。
- 2026-12-12 H2 和弦建議只在調內三和弦中挑，音訊用 chroma、MIDI 軌直接用音符（不經 SoundFont 合成，沒下載音色庫也能用）；結果顯示 r 後由使用者按套用。
- 2026-12-12 H2 小調用自然小調音階（調內音與預設進行都是），12 小節藍調在小調用 i7／iv7／V7。
- 2026-12-12 G2 在 G0 之前先做，標成「實驗性」：lego（base）與 turbo＋分軌過濾兩種都做、由使用者選，**預設 turbo＋分軌過濾**，等 G0 量到 base 在 4 GB 上的時間與 OOM 結果再改預設（照 G0 的決定規則）。
- 2026-12-12 base 模型做成選用元件，第一次選 lego 時才下載（4.79 GB，可續傳）；由 app 自己下載固定的 Hugging Face 版本，不交給 ACE-Step 在生成時自動下載，才能顯示大小、續傳、不留半個模型資料夾。模組 `studio/basemodel.rs` 給 G3／G4 共用。
- 2026-12-12 G2 turbo 做法用 cover（不用 text2music），才能保留來源的節奏與結構、和來源對齊；目標分軌對照 demucs 類別，吉他與鍵盤用 htdemucs_6s。turbo 結果放進混音的是分軌作品的目標分軌（不另存一份），其他分軌留在作品庫可查。
- 2026-12-12 G2 結果沿用 G1 的 `Mix.pending` 與 `perform_settle`（`Pending` 加選用欄位 `add`），不另開一套機制；量測寫在放入的作品資料夾 `addtrack.json`。
- 2026-12-12 G2 編輯器入口建立新混音（第 1 軌＝來源版本），版本有編輯清單時不提供，避免混音播放未編輯版本而對不齊。
- 2026-12-12 G2 預估時間用 E5 已量過的 turbo 與分軌數字推算（lego 另加 CFG ×2、50 步、90 秒載入），畫面註明未實測。
- 2026-12-12 G3 與 G2 同樣在 G0 之前先做、標成「實驗性」：complete（base）與 turbo cover 兩種做法由使用者選，**預設 turbo cover**，等 G0 再改預設。turbo 沒有 complete 的對應任務，備案用 cover（保留來源的旋律與結構、能對齊），UI 明寫 cover 是重新演奏來源而不是只加伴奏。
- 2026-12-12 G3 放進混音的是「所選類別所在的分軌」，不是全部分軌：來源本身（或 cover 重新演奏的旋律）多半落在沒選的分軌，不放進混音就不會和原軌重疊；其他分軌留在作品庫可查。能量占比 < 1% 的分軌不放。
- 2026-12-12 G3 空位規則：送出時和 G1／G2 一樣只要求 1 個空位（pending 佔 1 格）；完成時若空位少於要放的分軌數，不分軌、整段伴奏放成 1 軌並提示（混音上限 8 軌）。為此 `perform::settle` 的狀態函式改成收到剩餘空位，`JobState` 加 `Accomp`，仍沿用同一套 pending 機制。
- 2026-12-12 G3 量測以整段伴奏對來源（BPM、長度、起點），不逐條分軌量；分軌只列能量占比。比較函式抽成 `addtrack::compare` 給 G2／G3 共用。
- 2026-12-12 H1 模式存在 localStorage（和其他介面偏好一樣），不進設定檔與專案檔，「匯出逐樣本相同」由構造保證，並用 `tests/ui_mode.rs` 掃描原始碼防止模式流進算繪、匯出與存檔。
- 2026-12-12 H1 預設：已經在用的安裝（引擎已設定或略過過精靈）用專業模式，畫面不變；全新安裝用新手模式，安裝精靈裡可以直接改。
- 2026-12-12 H1 隱藏只改顯示：專案裡已有的效果、外掛、自動化等照樣套用並在旁邊註明；新手模式送出的新工作則用被隱藏選項的預設值（看到什麼就送什麼）。錄音延遲補償是裝置校正，照樣套用。
- 2026-12-12 H3 歌曲伴奏用 video 預設（−14 LUFS）：伴奏多半會上影音或串流平台，它們以 −14 LUFS 正規化；之後加了人聲要重新母帶時，在混音頁改預設即可。生成沿用 quick 工作流程，匯出 wav24＋mp3。
- 2026-12-12 H3 引導流程的母帶預設 Punch（不是 E2 的 Natural）：驗收要求匯出符合用途響度，Natural 遇到峰值高的曲子會被真峰值上限擋在目標以下；Punch 最多限幅 6 dB，較能貼近目標。步驟裡可改 Natural 或跳過。
- 2026-12-12 H3 一律走「混音 → 母帶 → 匯出」：跳過分軌時也建一條「整首」的混音，讓母帶與匯出只有一條路，產生的都是一般混音，可在混音頁接著做；代價是工作流程的循環／剪長度步驟不套用（見限制）。
- 2026-12-12 H3 引導進度存在 localStorage（`nusic.guided`），和介面模式一樣是畫面輔助，不進專案檔；每次進到混音相關步驟都從磁碟重讀混音，在專業模式改過的內容不會被覆蓋。
- 2026-12-12 H3 每次生成固定 2 個版本，讓「挑版本」一定有 A／B 可比（各工作流程原本的預設大多也是 2）。
- 2026-12-15 G4 併進 E6g 細分軌的比較表，不另開面板：extract 是「其他」列的一種來源，和判別式模型的結果並列，由使用者聽、看量測後挑選；殘差軌保證加總等於原混音（Peanut 的流程：多模型比較、每列挑一個）。只開放弦樂、銅管、木管、合成器四類（判別式模型分不出來的），一次一類。
- 2026-12-15 G4 沿用 G2 的 base 模型模組與 worker 的 extract 路徑，不改 worker 邏輯；結果先成為一般作品、再讀進工作階段，所以佇列、取消、失敗處理與其他生成相同。

## 待決事項

1. ~~base 模型是否預設在安裝精靈下載~~：G2 先做成第一次用到才下載（見決策紀錄）；G0 量完後再決定要不要放進安裝精靈。
2. G5 是否需要五線譜「可編輯」（目前只規劃唯讀檢視＋逐音輸入）。

## 使用者動作

- [ ] USER：在 MSI 上讓 G0 實測下載 base 模型並執行（需要 Peanut 在 thread 中同意遠端操作 ACE-Step 資料夾）— G0 之前。
