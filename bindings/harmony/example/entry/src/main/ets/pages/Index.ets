// SPDX-License-Identifier: Apache-2.0
// Two-tab offline translation app UI for HarmonyOS / OpenHarmony (Translate + Offline Models).
import { pasteboard } from '@kit.BasicServicesKit';
import {
  AppController,
  DownloadModelSpec,
  FEATURED_LANGUAGES,
  LanguageItem,
  RouteStatus,
  StateListener,
  TranslateResultView,
  displayLanguage,
  formatBytes,
  samplePhrase,
} from '../model/AppController';

@Entry
@Component
struct Index {
  private readonly controller: AppController = AppController.getInstance();
  private readonly tabsController: TabsController = new TabsController();
  private readonly selectOptions: SelectOption[] = FEATURED_LANGUAGES.map(
    (item: LanguageItem): SelectOption => ({ value: `${item.name} (${item.code})` })
  );
  private listener: StateListener | null = null;

  @State currentTab: number = 0;
  @State sourceIdx: number = 0; // zh
  @State targetIdx: number = 1; // en
  @State inputText: string = samplePhrase('zh');
  @State outputText: string = '';
  @State outputLatency: string = '';
  @State outputRoute: string = '';
  @State routeBadge: string = 'Starting…';
  @State routeReady: boolean = false;
  @State isPivotRoute: boolean = false;
  @State missingKeys: string[] = [];
  @State repairKeys: string[] = [];
  @State isTranslating: boolean = false;
  @State copied: boolean = false;
  @State statusMsg: string = '';

  @State searchQuery: string = '';
  @State onlyDownloaded: boolean = false;
  @State installedCount: number = 0;
  @State totalModelsCount: number = 0;
  @State installedBytes: number = 0;
  @State revision: number = 0;

  aboutToAppear(): void {
    const onUpdate: StateListener = () => {
      this.installedCount = this.controller.installedHex.size;
      this.totalModelsCount = this.controller.models.length;
      this.installedBytes = this.controller.installedTotalBytes();
      this.revision += 1;
      if (this.controller.lastMessage.length > 0) {
        this.statusMsg = this.controller.lastMessage;
      }
      this.refreshRoute();
    };
    this.listener = onUpdate;
    this.controller.subscribe(onUpdate);
    this.installedCount = this.controller.installedHex.size;
    this.totalModelsCount = this.controller.models.length;
    this.installedBytes = this.controller.installedTotalBytes();
    this.refreshRoute();
  }

  aboutToDisappear(): void {
    if (this.listener !== null) {
      this.controller.unsubscribe(this.listener);
      this.listener = null;
    }
  }

  private srcCode(): string {
    return FEATURED_LANGUAGES[this.sourceIdx].code;
  }

  private dstCode(): string {
    return FEATURED_LANGUAGES[this.targetIdx].code;
  }

  private refreshRoute(): void {
    const src = this.srcCode();
    const dst = this.dstCode();
    this.controller.resolveStatus(src, dst).then((st: RouteStatus) => {
      this.routeReady = st.ready;
      this.routeBadge = st.routeLabel;
      this.isPivotRoute = st.routeLabel.includes('Pivot');
      this.missingKeys = st.missingKeys;
      this.repairKeys = st.repairKeys;
      if (st.errorMessage.length > 0) {
        this.statusMsg = st.errorMessage;
      }
    });
  }

  private swapLanguages(): void {
    const oldSrc = this.sourceIdx;
    this.sourceIdx = this.targetIdx;
    this.targetIdx = oldSrc;
    this.copied = false;
    if (this.outputText.length > 0) {
      this.inputText = this.outputText;
      this.outputText = '';
      this.outputLatency = '';
      this.outputRoute = '';
    } else {
      this.inputText = samplePhrase(this.srcCode());
    }
    this.refreshRoute();
  }

  private async runTranslate(): Promise<void> {
    if (this.isTranslating) {
      this.controller.cancelTranslate();
      return;
    }
    const text = this.inputText.trim();
    if (text.length === 0) return;

    this.isTranslating = true;
    this.copied = false;
    this.statusMsg = '';
    try {
      const res: TranslateResultView = await this.controller.translate(
        this.inputText,
        this.srcCode(),
        this.dstCode()
      );
      this.outputText = res.text;
      this.outputLatency = `${res.latencyMs} ms`;
      this.outputRoute = res.routeLabel;
    } catch (err) {
      this.statusMsg = String(err);
      this.refreshRoute();
    } finally {
      this.isTranslating = false;
    }
  }

  private async downloadMissingAndTranslate(): Promise<void> {
    const keys = this.repairKeys.length > 0 ? this.repairKeys : this.missingKeys;
    if (keys.length === 0) return;
    let allOk = true;
    for (let i = 0; i < keys.length; i++) {
      const ok = await this.controller.downloadModel(keys[i]);
      if (!ok) {
        allOk = false;
        break;
      }
    }
    this.refreshRoute();
    if (allOk && this.inputText.trim().length > 0) {
      await this.runTranslate();
    }
  }

  private cancelMissingDownloads(): void {
    const keys = this.repairKeys.length > 0 ? this.repairKeys : this.missingKeys;
    for (let i = 0; i < keys.length; i++) {
      this.controller.cancelDownload(keys[i]);
    }
  }

  private copyOutput(): void {
    if (this.outputText.length === 0) return;
    try {
      const data = pasteboard.createData(pasteboard.MIMETYPE_TEXT_PLAIN, this.outputText);
      pasteboard.getSystemPasteboard().setData(data).then(() => {
        this.copied = true;
        try {
          this.getUIContext().getPromptAction().showToast({ message: 'Copied to clipboard' });
        } catch (_e) {
          this.statusMsg = 'Copied to clipboard';
        }
      });
    } catch (_e) {
      this.statusMsg = 'Copy failed';
    }
  }

  private filteredModels(): DownloadModelSpec[] {
    const _rev = this.revision;
    const q = this.searchQuery.trim().toLowerCase();
    const out: DownloadModelSpec[] = [];
    for (let i = 0; i < this.controller.models.length; i++) {
      const m = this.controller.models[i];
      if (this.onlyDownloaded &&
          !this.controller.installedHex.has(m.content) &&
          !this.controller.corruptHex.has(m.content)) {
        continue;
      }
      if (q.length > 0) {
        const title = `${displayLanguage(m.source)} ${displayLanguage(m.target)} ${m.source} ${m.target}`.toLowerCase();
        if (!title.includes(q)) continue;
      }
      out.push(m);
    }
    return out;
  }

  private missingProgressPercent(): number {
    const _rev = this.revision;
    const keys = this.repairKeys.length > 0 ? this.repairKeys : this.missingKeys;
    if (keys.length === 0) return -1;
    let active = 0;
    let sum = 0;
    for (let i = 0; i < keys.length; i++) {
      const pct = this.controller.downloadProgress.get(keys[i]);
      if (pct !== undefined) {
        active += 1;
        sum += pct;
      }
    }
    return active > 0 ? Math.round(sum / keys.length) : -1;
  }

  @Builder
  private tabItem(index: number, label: string, icon: Resource) {
    Column({ space: 3 }) {
      Row() {
        SymbolGlyph(icon)
          .fontSize(20)
          .fontColor([this.currentTab === index ? '#2563EB' : '#64748B'])
      }
      .width(56)
      .height(30)
      .borderRadius(15)
      .backgroundColor(this.currentTab === index ? '#EEF4FF' : Color.Transparent)
      .justifyContent(FlexAlign.Center)

      Text(label)
        .fontSize(11)
        .fontWeight(this.currentTab === index ? FontWeight.Medium : FontWeight.Regular)
        .fontColor(this.currentTab === index ? '#2563EB' : '#64748B')
    }
    .width('100%')
    .height('100%')
    .justifyContent(FlexAlign.Center)
    .onClick(() => {
      this.currentTab = index;
      this.tabsController.changeIndex(index);
    })
  }

  @Builder
  private translateTab() {
    Scroll() {
      Column({ space: 14 }) {
        // Floating language pair capsule
        Row({ space: 6 }) {
          Select(this.selectOptions)
            .selected(this.sourceIdx)
            .value(FEATURED_LANGUAGES[this.sourceIdx].name)
            .font({ size: 15, weight: FontWeight.Medium })
            .fontColor('#0F172A')
            .selectedOptionFontColor('#2563EB')
            .backgroundColor(Color.Transparent)
            .onSelect((index: number) => {
              this.sourceIdx = index;
              this.copied = false;
              this.refreshRoute();
            })
            .layoutWeight(1)

          Button({ type: ButtonType.Circle }) {
            SymbolGlyph($r('sys.symbol.arrow_left_arrow_right'))
              .fontSize(16)
              .fontColor(['#2563EB'])
          }
          .width(40)
          .height(40)
          .backgroundColor('#EEF4FF')
          .onClick(() => this.swapLanguages())

          Select(this.selectOptions)
            .selected(this.targetIdx)
            .value(FEATURED_LANGUAGES[this.targetIdx].name)
            .font({ size: 15, weight: FontWeight.Medium })
            .fontColor('#0F172A')
            .selectedOptionFontColor('#2563EB')
            .backgroundColor(Color.Transparent)
            .onSelect((index: number) => {
              this.targetIdx = index;
              this.copied = false;
              this.refreshRoute();
            })
            .layoutWeight(1)
        }
        .width('100%')
        .padding({ left: 10, right: 10, top: 6, bottom: 6 })
        .backgroundColor(Color.White)
        .borderRadius(28)
        .border({ width: 1, color: '#E6ECF5' })
        .shadow({ radius: 14, color: '#0C0F172A', offsetX: 0, offsetY: 4 })

        // Smart inline download / repair banner
        if (this.missingKeys.length > 0 || this.repairKeys.length > 0) {
          Column({ space: 12 }) {
            Row({ space: 12 }) {
              Row() {
                SymbolGlyph(this.repairKeys.length > 0
                  ? $r('sys.symbol.arrow_clockwise')
                  : $r('sys.symbol.circle_and_arrow_down'))
                  .fontSize(19)
                  .fontColor([Color.White])
              }
              .width(38)
              .height(38)
              .borderRadius(12)
              .backgroundColor(this.repairKeys.length > 0 ? '#D97706' : '#2563EB')
              .justifyContent(FlexAlign.Center)

              Column({ space: 2 }) {
                Text(this.repairKeys.length > 0 ? 'Offline Pack Needs Repair' : 'Offline Pack Required')
                  .fontSize(15)
                  .fontWeight(FontWeight.Medium)
                  .fontColor('#0F172A')
                Text(this.repairKeys.length > 0
                  ? `${this.repairKeys.length} pack damaged · Re-download to restore`
                  : `${this.missingKeys.length} ${this.missingKeys.length > 1 ? 'packs (via English)' : 'pack'} · ${formatBytes(this.controller.totalBytesForKeys(this.missingKeys))}`)
                  .fontSize(12)
                  .fontColor('#475569')
              }
              .alignItems(HorizontalAlign.Start)
              .layoutWeight(1)
            }
            .width('100%')

            if (this.missingProgressPercent() >= 0) {
              Column({ space: 8 }) {
                Progress({ value: this.missingProgressPercent(), total: 100, type: ProgressType.Linear })
                  .width('100%')
                  .color('#2563EB')
                  .backgroundColor('#DBEAFE')
                  .style({ strokeWidth: 6 })
                Row() {
                  Text(`Downloading & verifying (${this.missingProgressPercent()}%)…`)
                    .fontSize(12)
                    .fontColor('#1E40AF')
                  Blank()
                  Text('Cancel')
                    .fontSize(12)
                    .fontWeight(FontWeight.Medium)
                    .fontColor('#DC2626')
                    .onClick(() => this.cancelMissingDownloads())
                }
                .width('100%')
              }
            } else {
              Button(this.repairKeys.length > 0 ? 'Repair & Translate' : 'Download & Translate')
                .width('100%')
                .height(42)
                .fontSize(14)
                .fontWeight(FontWeight.Medium)
                .fontColor(Color.White)
                .backgroundColor(this.repairKeys.length > 0 ? '#D97706' : '#2563EB')
                .borderRadius(21)
                .onClick(() => { this.downloadMissingAndTranslate(); })
            }
          }
          .width('100%')
          .padding(16)
          .linearGradient({
            direction: GradientDirection.RightBottom,
            colors: [['#F0F6FF', 0.0], ['#E6F0FF', 1.0]],
          })
          .borderRadius(20)
          .border({ width: 1, color: '#CFE0FF' })
        }

        // Source text composer card
        Column({ space: 10 }) {
          Row({ space: 8 }) {
            Text(FEATURED_LANGUAGES[this.sourceIdx].name)
              .fontSize(13)
              .fontWeight(FontWeight.Medium)
              .fontColor('#475569')
            Text(this.srcCode().toUpperCase())
              .fontSize(10)
              .fontWeight(FontWeight.Bold)
              .fontColor('#2563EB')
              .backgroundColor('#EEF4FF')
              .padding({ left: 6, right: 6, top: 2, bottom: 2 })
              .borderRadius(6)
            Blank()
            Text('Sample')
              .fontSize(12)
              .fontWeight(FontWeight.Medium)
              .fontColor('#475569')
              .backgroundColor('#F1F5F9')
              .padding({ left: 10, right: 10, top: 5, bottom: 5 })
              .borderRadius(12)
              .onClick(() => {
                this.inputText = samplePhrase(this.srcCode());
                this.copied = false;
              })
            if (this.inputText.length > 0) {
              Row() {
                SymbolGlyph($r('sys.symbol.xmark'))
                  .fontSize(13)
                  .fontColor(['#64748B'])
              }
              .width(26)
              .height(26)
              .borderRadius(13)
              .backgroundColor('#F1F5F9')
              .justifyContent(FlexAlign.Center)
              .onClick(() => {
                this.inputText = '';
                this.outputText = '';
                this.outputLatency = '';
                this.outputRoute = '';
                this.copied = false;
              })
            }
          }
          .width('100%')

          TextArea({ text: this.inputText, placeholder: 'Enter text to translate offline…' })
            .fontSize(19)
            .lineHeight(28)
            .fontColor('#0F172A')
            .placeholderColor('#94A3B8')
            .backgroundColor(Color.Transparent)
            .padding(0)
            .constraintSize({ minHeight: 112 })
            .width('100%')
            .onChange((val: string) => {
              this.inputText = val;
            })

          Divider().color('#EFF3F8').strokeWidth(1)

          Row() {
            Row({ space: 6 }) {
              Circle({ width: 7, height: 7 })
                .fill(this.routeReady ? (this.isPivotRoute ? '#4F46E5' : '#10B981') : '#F59E0B')
              Text(this.routeReady
                ? (this.isPivotRoute ? 'Pivot · Offline' : 'Direct · Offline')
                : this.routeBadge)
                .fontSize(12)
                .fontWeight(FontWeight.Medium)
                .fontColor(this.routeReady ? (this.isPivotRoute ? '#4338CA' : '#047857') : '#B45309')
            }
            .padding({ left: 10, right: 10, top: 5, bottom: 5 })
            .borderRadius(12)
            .backgroundColor(this.routeReady ? (this.isPivotRoute ? '#EEF2FF' : '#ECFDF5') : '#FFFBEB')

            Blank()

            Button(this.isTranslating ? 'Stop' : 'Translate')
              .height(40)
              .padding({ left: 22, right: 22 })
              .fontSize(14)
              .fontWeight(FontWeight.Medium)
              .fontColor(Color.White)
              .backgroundColor(this.isTranslating ? '#DC2626' : '#2563EB')
              .borderRadius(20)
              .shadow({
                radius: 10,
                color: this.isTranslating ? '#30DC2626' : '#352563EB',
                offsetX: 0,
                offsetY: 3,
              })
              .enabled(this.controller.ready && (this.isTranslating ||
                (this.missingKeys.length === 0 && this.repairKeys.length === 0 && this.inputText.trim().length > 0)))
              .onClick(() => { this.runTranslate(); })
          }
          .width('100%')
        }
        .width('100%')
        .padding(18)
        .backgroundColor(Color.White)
        .borderRadius(22)
        .border({ width: 1, color: '#E6ECF5' })
        .shadow({ radius: 16, color: '#0C0F172A', offsetX: 0, offsetY: 4 })

        // Hero translation output card
        if (this.outputText.length > 0) {
          Column({ space: 12 }) {
            Row({ space: 8 }) {
              Text(FEATURED_LANGUAGES[this.targetIdx].name)
                .fontSize(13)
                .fontWeight(FontWeight.Bold)
                .fontColor('#1D4ED8')
              if (this.outputLatency.length > 0) {
                Text(`${this.outputLatency} · ${this.outputRoute}`)
                  .fontSize(11)
                  .fontWeight(FontWeight.Medium)
                  .fontColor('#3B82F6')
                  .backgroundColor('#E5EFFF')
                  .padding({ left: 8, right: 8, top: 3, bottom: 3 })
                  .borderRadius(10)
              }
              Blank()
              Row({ space: 4 }) {
                SymbolGlyph(this.copied ? $r('sys.symbol.checkmark_circle_fill') : $r('sys.symbol.doc_plaintext'))
                  .fontSize(14)
                  .fontColor([this.copied ? '#059669' : '#2563EB'])
                Text(this.copied ? 'Copied' : 'Copy')
                  .fontSize(12)
                  .fontWeight(FontWeight.Medium)
                  .fontColor(this.copied ? '#059669' : '#2563EB')
              }
              .padding({ left: 10, right: 10, top: 5, bottom: 5 })
              .borderRadius(12)
              .backgroundColor(this.copied ? '#ECFDF5' : '#E5EFFF')
              .onClick(() => this.copyOutput())
            }
            .width('100%')

            Text(this.outputText)
              .fontSize(20)
              .lineHeight(30)
              .fontWeight(FontWeight.Medium)
              .fontColor('#0F172A')
              .copyOption(CopyOptions.LocalDevice)
              .width('100%')
          }
          .width('100%')
          .padding(18)
          .backgroundColor('#F6F9FF')
          .borderRadius(22)
          .border({ width: 1, color: '#D3E3FF' })
          .shadow({ radius: 14, color: '#0F2563EB', offsetX: 0, offsetY: 4 })
        }

        if (this.statusMsg.length > 0) {
          Text(this.statusMsg)
            .fontSize(12)
            .fontColor('#64748B')
            .padding({ left: 4, right: 4 })
            .width('100%')
        }
      }
      .padding({ left: 16, right: 16, top: 8, bottom: 20 })
    }
    .align(Alignment.TopStart)
    .scrollBar(BarState.Off)
    .width('100%')
    .height('100%')
    .backgroundColor('#F2F5FA')
  }

  @Builder
  private modelsTab() {
    Column({ space: 12 }) {
      // Hero gradient storage overview card
      Column({ space: 12 }) {
        Row() {
          Text('ON-DEVICE STORAGE')
            .fontSize(11)
            .fontWeight(FontWeight.Bold)
            .letterSpacing(0.8)
            .fontColor('#CFE0FF')
          Blank()
          Row({ space: 5 }) {
            SymbolGlyph($r('sys.symbol.clean'))
              .fontSize(13)
              .fontColor([Color.White])
            Text('Free Cache')
              .fontSize(12)
              .fontWeight(FontWeight.Medium)
              .fontColor(Color.White)
          }
          .padding({ left: 10, right: 10, top: 5, bottom: 5 })
          .borderRadius(14)
          .backgroundColor('#28FFFFFF')
          .onClick(() => { this.controller.reclaimCache(); })
        }
        .width('100%')

        Row() {
          Row({ space: 6 }) {
            Text(`${this.installedCount}`)
              .fontSize(30)
              .fontWeight(FontWeight.Bold)
              .fontColor(Color.White)
            Text(`/ ${this.totalModelsCount} packs`)
              .fontSize(14)
              .fontColor('#DBEAFE')
              .margin({ bottom: 4 })
          }
          .alignItems(VerticalAlign.Bottom)

          Blank()

          Text(formatBytes(this.installedBytes))
            .fontSize(14)
            .fontWeight(FontWeight.Medium)
            .fontColor(Color.White)
            .padding({ left: 12, right: 12, top: 6, bottom: 6 })
            .borderRadius(14)
            .backgroundColor('#22FFFFFF')
        }
        .width('100%')
      }
      .width('100%')
      .padding(18)
      .borderRadius(22)
      .linearGradient({
        direction: GradientDirection.RightBottom,
        colors: [['#1E3A8A', 0.0], ['#2563EB', 0.55], ['#3B82F6', 1.0]],
      })
      .shadow({ radius: 18, color: '#352563EB', offsetX: 0, offsetY: 6 })

      // Pill search bar
      Search({ value: this.searchQuery, placeholder: 'Search language (e.g. 中文, ja, es)' })
        .height(42)
        .backgroundColor(Color.White)
        .placeholderColor('#94A3B8')
        .border({ width: 1, color: '#E6ECF5', radius: 21 })
        .onChange((val: string) => { this.searchQuery = val; })

      // Modern segmented control
      Row({ space: 4 }) {
        Button(`All Packs (${this.totalModelsCount})`)
          .layoutWeight(1)
          .height(34)
          .fontSize(13)
          .fontWeight(this.onlyDownloaded ? FontWeight.Regular : FontWeight.Medium)
          .backgroundColor(this.onlyDownloaded ? Color.Transparent : Color.White)
          .fontColor(this.onlyDownloaded ? '#64748B' : '#0F172A')
          .borderRadius(11)
          .shadow(this.onlyDownloaded ? undefined : { radius: 6, color: '#140F172A', offsetX: 0, offsetY: 2 })
          .onClick(() => { this.onlyDownloaded = false; })

        Button(`Downloaded (${this.installedCount})`)
          .layoutWeight(1)
          .height(34)
          .fontSize(13)
          .fontWeight(this.onlyDownloaded ? FontWeight.Medium : FontWeight.Regular)
          .backgroundColor(this.onlyDownloaded ? Color.White : Color.Transparent)
          .fontColor(this.onlyDownloaded ? '#0F172A' : '#64748B')
          .borderRadius(11)
          .shadow(this.onlyDownloaded ? { radius: 6, color: '#140F172A', offsetX: 0, offsetY: 2 } : undefined)
          .onClick(() => { this.onlyDownloaded = true; })
      }
      .width('100%')
      .padding(4)
      .backgroundColor('#E5EBF4')
      .borderRadius(14)

      if (this.filteredModels().length === 0) {
        Column({ space: 10 }) {
          Row() {
            SymbolGlyph($r('sys.symbol.circle_and_arrow_down'))
              .fontSize(26)
              .fontColor(['#2563EB'])
          }
          .width(56)
          .height(56)
          .borderRadius(28)
          .backgroundColor('#EEF4FF')
          .justifyContent(FlexAlign.Center)

          Text(this.onlyDownloaded ? 'No offline packs yet' : 'No matching languages')
            .fontSize(16)
            .fontWeight(FontWeight.Medium)
            .fontColor('#0F172A')

          Text(this.onlyDownloaded
            ? 'Switch to All Packs to download languages for offline translation.'
            : 'Try searching by language name or code such as zh, ja, or es.')
            .fontSize(13)
            .fontColor('#64748B')
            .textAlign(TextAlign.Center)
            .padding({ left: 24, right: 24 })
        }
        .width('100%')
        .layoutWeight(1)
        .justifyContent(FlexAlign.Center)
      } else {
        List({ space: 10 }) {
          ForEach(this.filteredModels(), (m: DownloadModelSpec) => {
            ListItem() {
              this.modelRow(m)
            }
          }, (m: DownloadModelSpec): string => `${m.content}-${this.revision}`)
        }
        .scrollBar(BarState.Off)
        .layoutWeight(1)
        .width('100%')
      }
    }
    .padding({ left: 16, right: 16, top: 8, bottom: 8 })
    .width('100%')
    .height('100%')
    .backgroundColor('#F2F5FA')
  }

  @Builder
  private modelRow(m: DownloadModelSpec) {
    Row({ space: 12 }) {
      // Language pair monogram badge
      Column({ space: 1 }) {
        if (this.controller.installedHex.has(m.content)) {
          SymbolGlyph($r('sys.symbol.checkmark_circle_fill'))
            .fontSize(20)
            .fontColor(['#059669'])
        } else {
          Text(m.source.toUpperCase())
            .fontSize(11)
            .fontWeight(FontWeight.Bold)
            .fontColor('#2563EB')
          Text(m.target.toUpperCase())
            .fontSize(10)
            .fontWeight(FontWeight.Medium)
            .fontColor('#64748B')
        }
      }
      .width(42)
      .height(42)
      .borderRadius(13)
      .backgroundColor(this.controller.installedHex.has(m.content) ? '#ECFDF5' : '#EEF4FF')
      .justifyContent(FlexAlign.Center)

      Column({ space: 4 }) {
        Text(`\u200E\u2066${displayLanguage(m.source)}\u2069 → \u2066${displayLanguage(m.target)}\u2069`)
          .fontSize(15)
          .fontWeight(FontWeight.Medium)
          .fontColor('#0F172A')
          .maxLines(1)
          .textOverflow({ overflow: TextOverflow.Ellipsis })

        Row({ space: 6 }) {
          Text(`${formatBytes(m.totalBytes)} · ${m.architecture}`)
            .fontSize(12)
            .fontColor('#64748B')
          if (this.controller.downloadProgress.has(m.content)) {
            Text(`${this.controller.downloadProgress.get(m.content) ?? 0}%`)
              .fontSize(11)
              .fontWeight(FontWeight.Medium)
              .fontColor('#2563EB')
          } else if (this.controller.corruptHex.has(m.content)) {
            Text('Repair')
              .fontSize(11)
              .fontWeight(FontWeight.Medium)
              .fontColor('#D97706')
          } else if (this.controller.installedHex.has(m.content)) {
            Text('Installed')
              .fontSize(11)
              .fontWeight(FontWeight.Medium)
              .fontColor('#059669')
          }
        }

        if (this.controller.downloadProgress.has(m.content)) {
          Progress({
            value: this.controller.downloadProgress.get(m.content) ?? 0,
            total: 100,
            type: ProgressType.Linear,
          })
            .width('100%')
            .color('#2563EB')
            .backgroundColor('#DBEAFE')
            .style({ strokeWidth: 5 })
        }
      }
      .alignItems(HorizontalAlign.Start)
      .layoutWeight(1)

      if (this.controller.downloadProgress.has(m.content)) {
        Button({ type: ButtonType.Circle }) {
          SymbolGlyph($r('sys.symbol.xmark'))
            .fontSize(14)
            .fontColor(['#DC2626'])
        }
        .width(34)
        .height(34)
        .backgroundColor('#FEF2F2')
        .onClick(() => this.controller.cancelDownload(m.content))
      } else if (this.controller.corruptHex.has(m.content)) {
        Button('Repair')
          .fontSize(12)
          .fontWeight(FontWeight.Medium)
          .height(32)
          .padding({ left: 14, right: 14 })
          .borderRadius(16)
          .backgroundColor('#FEF3C7')
          .fontColor('#B45309')
          .onClick(() => { this.controller.downloadModel(m.content); })
      } else if (this.controller.installedHex.has(m.content)) {
        Button({ type: ButtonType.Circle }) {
          SymbolGlyph($r('sys.symbol.trash'))
            .fontSize(16)
            .fontColor(['#DC2626'])
        }
        .width(34)
        .height(34)
        .backgroundColor('#FEF2F2')
        .onClick(() => { this.controller.deleteModel(m.content); })
      } else {
        Button('Get')
          .fontSize(13)
          .fontWeight(FontWeight.Bold)
          .height(32)
          .padding({ left: 18, right: 18 })
          .borderRadius(16)
          .backgroundColor('#EEF4FF')
          .fontColor('#2563EB')
          .onClick(() => { this.controller.downloadModel(m.content); })
      }
    }
    .width('100%')
    .padding(14)
    .backgroundColor(Color.White)
    .borderRadius(18)
    .border({ width: 1, color: '#E8EDF5' })
    .shadow({ radius: 10, color: '#090F172A', offsetX: 0, offsetY: 2 })
  }

  build() {
    Column() {
      // Seamless modern header bar
      Row() {
        Text(this.currentTab === 0 ? 'Translate' : 'Offline Models')
          .fontSize(26)
          .fontWeight(FontWeight.Bold)
          .fontColor('#0F172A')

        Blank()

        Row({ space: 6 }) {
          Circle({ width: 7, height: 7 })
            .fill(this.installedCount > 0 ? '#10B981' : '#2563EB')
          Text(this.installedCount > 0 ? `${this.installedCount} Offline` : 'On-Device')
            .fontSize(12)
            .fontWeight(FontWeight.Medium)
            .fontColor('#334155')
        }
        .padding({ left: 10, right: 12, top: 6, bottom: 6 })
        .borderRadius(16)
        .backgroundColor(Color.White)
        .border({ width: 1, color: '#E6ECF5' })
        .onClick(() => {
          this.currentTab = 1;
          this.tabsController.changeIndex(1);
        })
      }
      .width('100%')
      .padding({ left: 18, right: 18, top: 14, bottom: 10 })
      .backgroundColor('#F2F5FA')

      Tabs({ barPosition: BarPosition.End, index: this.currentTab, controller: this.tabsController }) {
        TabContent() {
          this.translateTab()
        }
        .tabBar(this.tabItem(0, 'Translate', $r('sys.symbol.translate')))

        TabContent() {
          this.modelsTab()
        }
        .tabBar(this.tabItem(1, 'Models', $r('sys.symbol.circle_and_arrow_down')))
      }
      .barHeight(64)
      .barBackgroundColor(Color.White)
      .divider({ strokeWidth: 1, color: '#E8EDF5' })
      .onChange((idx: number) => { this.currentTab = idx; })
      .layoutWeight(1)
    }
    .width('100%')
    .height('100%')
    .backgroundColor('#F2F5FA')
  }
}
