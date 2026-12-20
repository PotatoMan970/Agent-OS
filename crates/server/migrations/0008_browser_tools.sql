-- Give agents that already hold browser.open the new browser interaction tools.

UPDATE agent_version
SET tools_json = json_insert(tools_json, '$[#]', 'browser.click')
WHERE EXISTS (SELECT 1 FROM json_each(agent_version.tools_json) WHERE value = 'browser.open')
  AND NOT EXISTS (SELECT 1 FROM json_each(agent_version.tools_json) WHERE value = 'browser.click');

UPDATE agent_version
SET tools_json = json_insert(tools_json, '$[#]', 'browser.type')
WHERE EXISTS (SELECT 1 FROM json_each(agent_version.tools_json) WHERE value = 'browser.open')
  AND NOT EXISTS (SELECT 1 FROM json_each(agent_version.tools_json) WHERE value = 'browser.type');

UPDATE agent_version
SET tools_json = json_insert(tools_json, '$[#]', 'browser.press')
WHERE EXISTS (SELECT 1 FROM json_each(agent_version.tools_json) WHERE value = 'browser.open')
  AND NOT EXISTS (SELECT 1 FROM json_each(agent_version.tools_json) WHERE value = 'browser.press');

UPDATE agent_version
SET tools_json = json_insert(tools_json, '$[#]', 'browser.scroll')
WHERE EXISTS (SELECT 1 FROM json_each(agent_version.tools_json) WHERE value = 'browser.open')
  AND NOT EXISTS (SELECT 1 FROM json_each(agent_version.tools_json) WHERE value = 'browser.scroll');

UPDATE agent_version
SET tools_json = json_insert(tools_json, '$[#]', 'browser.screenshot')
WHERE EXISTS (SELECT 1 FROM json_each(agent_version.tools_json) WHERE value = 'browser.open')
  AND NOT EXISTS (SELECT 1 FROM json_each(agent_version.tools_json) WHERE value = 'browser.screenshot');

UPDATE agent_version
SET tools_json = json_insert(tools_json, '$[#]', 'browser.video')
WHERE EXISTS (SELECT 1 FROM json_each(agent_version.tools_json) WHERE value = 'browser.open')
  AND NOT EXISTS (SELECT 1 FROM json_each(agent_version.tools_json) WHERE value = 'browser.video');

UPDATE agent_version
SET tools_json = json_insert(tools_json, '$[#]', 'browser.close')
WHERE EXISTS (SELECT 1 FROM json_each(agent_version.tools_json) WHERE value = 'browser.open')
  AND NOT EXISTS (SELECT 1 FROM json_each(agent_version.tools_json) WHERE value = 'browser.close');
