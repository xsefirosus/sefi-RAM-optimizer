import { useMemoryStream } from "../../hooks/useMemoryStream";
import { useProcessStream } from "../../hooks/useProcessStream";
import { MemoryHistoryChart } from "../charts/MemoryHistoryChart";
import { MemoryTiles } from "./MemoryTiles";
import { ProcessTable } from "./ProcessTable";

export function Dashboard() {
  const { snapshot } = useMemoryStream();
  const { processes } = useProcessStream();

  return (
    <div className="space-y-5">
      <MemoryTiles snapshot={snapshot} />
      <MemoryHistoryChart />
      <ProcessTable processes={processes} />
      {/* a11y live region for screen readers when data updates */}
      <div className="sr-only" aria-live="polite" aria-atomic="false">
        {snapshot ? `Memory updated: ${(snapshot.usedPhysicalBytes / 1024 ** 3).toFixed(1)} GB used` : "Waiting for memory data"}
      </div>
    </div>
  );
}
