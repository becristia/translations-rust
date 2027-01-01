// SPDX-License-Identifier: Apache-2.0
import { AbilityConstant, AbilityStage } from '@kit.AbilityKit';
import { MemoryLevel } from '@translations/engine';
import { AppController } from '../model/AppController';

export default class MyAbilityStage extends AbilityStage {
  onMemoryLevel(level: AbilityConstant.MemoryLevel): void {
    const mapped: MemoryLevel = level as number as MemoryLevel;
    AppController.getInstance().handleMemoryLevel(mapped);
  }
}
