import type { ReactNode } from "react";

import { MAX_DIMENSION, prefixOf, type AreaGrid } from "./layout";

type SeatLike = { seat_id: string; seat_code: string };

const byCode = <S extends SeatLike>(a: S, b: S) =>
  a.seat_code.localeCompare(b.seat_code, undefined, { numeric: true });

const tileGrid = "grid grid-cols-[repeat(auto-fill,minmax(8.5rem,1fr))] gap-2";

/** Map used when no physical layout exists: grouped by seat code prefix only. */
export function PrefixMap<S extends SeatLike>({
  seats,
  renderSeat,
  note,
}: {
  seats: readonly S[];
  renderSeat: (seat: S) => ReactNode;
  note: ReactNode;
}) {
  const groups = new Map<string, S[]>();
  for (const seat of [...seats].sort(byCode)) {
    const key = prefixOf(seat.seat_code);
    groups.set(key, [...(groups.get(key) ?? []), seat]);
  }
  return (
    <div className="space-y-4 border bg-card p-4 sm:p-6">
      <p className="text-xs text-muted-foreground">{note}</p>
      {[...groups].map(([prefix, group]) => (
        <div
          key={prefix}
          role="group"
          aria-label={`Seat code prefix ${prefix}`}
          className="flex gap-3"
        >
          <span
            className="flex w-6 shrink-0 items-center justify-center font-mono text-sm font-semibold text-muted-foreground"
            title="Seat code prefix"
          >
            {prefix}
          </span>
          <div className={`${tileGrid} flex-1`}>
            {group.map((seat) => (
              <div key={seat.seat_id} className="contents">
                {renderSeat(seat)}
              </div>
            ))}
          </div>
        </div>
      ))}
    </div>
  );
}

/** Physical map: each area is a rows by columns grid; empty cells stay blank. */
export function AreaMap<S extends SeatLike>({
  areas,
  notPlaced,
  renderSeat,
}: {
  areas: readonly AreaGrid<S>[];
  notPlaced: readonly S[];
  renderSeat: (seat: S) => ReactNode;
}) {
  return (
    <div className="space-y-6 border bg-card p-4 sm:p-6">
      <p className="text-xs text-muted-foreground">
        Arranged by the configured physical layout. Blank cells are aisles or
        gaps.
      </p>
      {areas.map((area) => (
        <section
          key={area.name}
          role="group"
          aria-label={`Area ${area.name}`}
          className="space-y-2"
        >
          <h3 className="text-sm font-semibold">
            {area.name}{" "}
            <span className="font-normal text-muted-foreground">
              {area.seatCount} {area.seatCount === 1 ? "seat" : "seats"} shown ·{" "}
              {area.rows} rows × {area.columns} columns
            </span>
          </h3>
          {area.rows > MAX_DIMENSION || area.columns > MAX_DIMENSION ? (
            <ol
              data-testid={`area-list-${area.name}`}
              className={`${tileGrid} max-h-96 overflow-y-auto`}
            >
              {area.seats.map(({ seat, row, column }) => (
                <li key={seat.seat_id} className="space-y-1">
                  <p className="text-xs text-muted-foreground">
                    Row {row}, column {column}
                  </p>
                  {renderSeat(seat)}
                </li>
              ))}
            </ol>
          ) : (
            <div className="max-h-[70vh] overflow-auto">
              <div
                data-testid={`area-grid-${area.name}`}
                className="grid gap-2"
                style={{
                  gridTemplateColumns: `repeat(${area.columns}, minmax(8.5rem, 1fr))`,
                  gridTemplateRows: `repeat(${area.rows}, minmax(3rem, auto))`,
                }}
              >
                {area.seats.map(({ seat, row, column }) => (
                  <div
                    key={seat.seat_id}
                    className="relative grid"
                    data-cell={`${row},${column}`}
                    style={{ gridRow: row, gridColumn: column }}
                  >
                    <span className="sr-only">
                      Row {row}, column {column}
                    </span>
                    {renderSeat(seat)}
                  </div>
                ))}
              </div>
            </div>
          )}
        </section>
      ))}
      {notPlaced.length > 0 && (
        <section
          role="group"
          aria-label="Not placed"
          className="space-y-2 border-t pt-4"
        >
          <h3 className="text-sm font-semibold">
            Not placed ({notPlaced.length})
          </h3>
          <div className={tileGrid}>
            {[...notPlaced].sort(byCode).map((seat) => (
              <div key={seat.seat_id} className="contents">
                {renderSeat(seat)}
              </div>
            ))}
          </div>
        </section>
      )}
    </div>
  );
}
