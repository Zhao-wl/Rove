fn unity_source() -> String {
    let mut source = String::from(
        "using UnityEngine;\nusing System.Collections.Generic;\nnamespace BenchFixtures {\n",
    );
    for index in 0.. {
        let class = format!(
            r#"    public sealed class MovementController{index} : MonoBehaviour
    {{
        #region Configuration
        [SerializeField] private float speed = 2.5f;
        [SerializeField] private Transform target;
        private readonly List<Vector3> waypoints = new List<Vector3>();
        public bool IsActive {{ get; private set; }}
        public int WaypointCount => waypoints.Count;
        #endregion

        private void Awake()
        {{
            IsActive = target != null;
            waypoints.Add(transform.position);
        }}

        private void Update()
        {{
            if (!IsActive)
                return;

            var step = speed * Time.deltaTime;
            transform.position = Vector3.MoveTowards(transform.position, target.position, step);
        }}

        #if UNITY_EDITOR
        private void OnValidate()
        {{
            if (speed < 0)
            {{
                Debug.LogWarning($"Negative speed on {{gameObject.name}}: {{speed:F2}}", this);
                speed = 0;
            }}
        }}
        #endif
    }}
"#
        );
        if source.len() + class.len() + 2 > 1_000_000 {
            break;
        }
        source.push_str(&class);
    }
    source.push_str(&" ".repeat(1_000_000 - source.len() - 2));
    source.push_str("}\n");
    assert_eq!(source.len(), 1_000_000);
    source
}

fn main() {
    use std::io::Write;
    std::io::stdout().write_all(unity_source().as_bytes()).unwrap();
}
