<script lang="ts">
  let { size = 24 }: { size?: number } = $props();
</script>

<svg
  width={size}
  height={size}
  viewBox="0 0 256 256"
  fill="none"
  style="flex:none"
  aria-hidden="true"
>
  <rect x="10" y="10" width="236" height="236" rx="48" fill="#0D121B" stroke="var(--accent)" stroke-width="12" />
  <path
    d="M58 96 C92 64, 152 64, 194 94 C160 88, 122 94, 96 116 L154 116 L136 132 L64 132 C54 132, 48 106, 58 96 Z"
    fill="var(--accent)"
  />
  <path
    d="M198 160 C164 192, 104 192, 62 162 C96 168, 134 162, 160 140 L102 140 L120 124 L192 124 C202 124, 208 150, 198 160 Z"
    fill="color-mix(in srgb, var(--accent) 55%, var(--bg))"
  />
  <circle cx="128" cy="128" r="9" fill="var(--bg)" stroke="var(--gold)" stroke-width="5" />
</svg>
