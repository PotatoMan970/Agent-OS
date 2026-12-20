-- Give the main orchestrator the ability to delete specialist agents.

UPDATE agent_version
SET tools_json = json_insert(tools_json, '$[#]', 'agent.delete')
WHERE id IN (SELECT current_version_id FROM agent WHERE is_main = 1)
  AND NOT EXISTS (
      SELECT 1 FROM json_each(agent_version.tools_json) WHERE value = 'agent.delete'
  );
