import { Sunrise } from "lucide-react";
export function City() {
  return (
    <div className="city">
      <div className="brand">
        <Sunrise size={31} strokeWidth={2.25} />
        <span>Golden Hour</span>
      </div>
      <div className="headline">
        <small>BYTE CITY &nbsp; / &nbsp; FRAUD OPERATIONS</small>
        <h1>
          Every minute
          <br />
          matters<span>.</span>
        </h1>
        <p>Secure access for fraud officers and administrators in Byte City.</p>
      </div>
      <svg
        aria-hidden="true"
        viewBox="0 0 660 350"
        preserveAspectRatio="xMidYMax slice"
      >
        <defs>
          <linearGradient id="sun" x2="0" y2="1">
            <stop stopColor="#ffdc8b" />
            <stop offset="1" stopColor="#ff8a47" />
          </linearGradient>
          <pattern
            id="light"
            width="14"
            height="16"
            patternUnits="userSpaceOnUse"
          >
            <rect width="4" height="6" fill="#90bafa" opacity=".42" />
          </pattern>
        </defs>
        <circle
          cx="390"
          cy="186"
          r="164"
          fill="none"
          stroke="#fbd28b"
          opacity=".23"
        />
        <circle cx="390" cy="186" r="144" fill="url(#sun)" />
        {[0, 1, 2].map((i) => (
          <g key={i}>
            {Array.from({ length: 18 }, (_, n) => {
              const h =
                30 +
                (Math.floor(61 * Math.abs(Math.sin(n * 68 + i * 5))) + 20) *
                  (1 + i * 0.13) +
                Math.abs(n - 10) * 7 -
                i * 24;
              const x = n * 41 - 24 - i * 8;
              return (
                <g
                  key={n}
                  transform={"translate(" + x + " " + (260 - h) + ")"}
                  fill={["#546a99", "#263f70", "#0b1e3e"][i]}
                >
                  <rect width="42" height={h + 2} />
                  <rect x="7" y="-9" width="27" height="10" />
                  {n % 3 === 1 && <rect x="22" width="2" y="-32" height="33" />}
                  <rect
                    x="5"
                    y="8"
                    width="28"
                    height={h * 0.7}
                    fill="url(#light)"
                  />
                </g>
              );
            })}
          </g>
        ))}
        <path d="M0 260h660v90H0" fill="#0b1e3e" />
        {Array.from({ length: 28 }, (_, i) => (
          <path
            key={i}
            stroke={i % 3 ? "#5776ab" : "#ffcf78"}
            opacity=".52"
            strokeWidth={i % 3 ? 1 : 2}
            d={
              "M" +
              ((i * 93) % 590) +
              " " +
              (266 + ((i * 13) % 80)) +
              "h" +
              (22 + ((i * 11) % 134))
            }
          />
        ))}
        <path
          d="M-20 231L125 148L261 209L413 142L542 181L680 105"
          fill="none"
          stroke="#ffce75"
          strokeWidth="2"
        />
        {[
          [125, 148],
          [261, 209],
          [413, 142],
          [542, 181],
        ].map(([x, y]) => (
          <g key={x}>
            <circle cx={x} cy={y} r="12" fill="#ffcf7a" opacity=".24" />
            <circle
              cx={x}
              cy={y}
              r="5"
              fill="#ffda8a"
              stroke="#12284a"
              strokeWidth="2"
            />
          </g>
        ))}
      </svg>
    </div>
  );
}
