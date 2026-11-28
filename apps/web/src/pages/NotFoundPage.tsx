import { useNavigate } from "react-router-dom";
import { Button, EmptyState } from "../components/ui";

export function NotFoundPage(): JSX.Element {
  const navigate = useNavigate();
  return (
    <div className="page">
      <EmptyState
        icon="spark"
        title="页面不存在"
        description="链接可能已失效，或该功能尚未开放。"
        action={
          <Button variant="secondary" onClick={() => navigate("/")}>
            返回设备列表
          </Button>
        }
      />
    </div>
  );
}
