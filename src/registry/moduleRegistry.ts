import type { SimulatorModuleDefinition, WorkspaceViewId } from './types';

class SimulatorModuleRegistry {
  private modules = new Map<WorkspaceViewId, SimulatorModuleDefinition>();
  private order: WorkspaceViewId[] = [];

  register(module: SimulatorModuleDefinition): void {
    if (!this.modules.has(module.id)) {
      this.order.push(module.id);
    }
    this.modules.set(module.id, module);
  }

  get(id: WorkspaceViewId): SimulatorModuleDefinition | undefined {
    return this.modules.get(id);
  }

  list(): SimulatorModuleDefinition[] {
    return this.order
      .map((id) => this.modules.get(id))
      .filter((m): m is SimulatorModuleDefinition => Boolean(m));
  }
}

export const simulatorRegistry = new SimulatorModuleRegistry();
