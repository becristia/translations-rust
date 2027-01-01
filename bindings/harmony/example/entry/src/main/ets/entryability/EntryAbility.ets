// SPDX-License-Identifier: Apache-2.0
import { UIAbility, Want } from '@kit.AbilityKit';
import { window } from '@kit.ArkUI';
import { AppController } from '../model/AppController';

export default class EntryAbility extends UIAbility {
  onCreate(_want: Want): void {
    AppController.getInstance().bootstrap(this.context);
  }

  onWindowStageCreate(stage: window.WindowStage): void {
    stage.loadContent('pages/Index');
  }

  onDestroy(): void {
    AppController.getInstance().shutdown();
  }
}
